//! Parser-guided backtracking repair for broken JSON and JSON5 documents.
//!
//! Uses a fast, exact JSON5 LL(1) state machine with a sliding checkpoint ring
//! buffer and local depth-1 / depth-2 lookahead backtracking to repair:
//! - Missing opening or closing quotes (`"`, `'`) on keys and values
//! - Missing commas (`,`) and colons (`:`)
//! - Missing, mismatched, or stray `{}` / `[]` delimiters (with multiline indentation)
//! - Adjacent two-character special-character deletions (e.g. `",`, `":`, `,"`, `:"`,
//!   `},`, `],`, `,{`, `,[`, `:{`, `:[`, `{"`, `["`, `"}`, `"]`, `[{`, `}]`, `""`)
//! - Raw unescaped newlines inside string literals and newline-split keys/bare literals
//! - Truncated strings and containers at EOF
//!
//! Valid JSON5 documents return unchanged in a single zero-allocation pass.

use std::collections::VecDeque;

const MAX_CHECKPOINTS: usize = 16;
const LOOKAHEAD_BYTES: usize = 8 * 1024;
const LOOKAHEAD_TOKENS: usize = 48;
const MAX_REPAIRS_PER_DOC: usize = 10_000;
const DEPTH2_MAX_BEAM: usize = 12;

/// Repairs broken JSON/JSON5 documents while preserving valid JSON5 syntax,
/// comments, formatting, and line endings.
pub(crate) fn repair(source: &str) -> String {
    if source.is_empty() {
        return String::new();
    }

    // Fast zero-allocation validity check: already-valid JSON5 is returned untouched.
    if is_valid_json5(source) {
        return source.to_owned();
    }

    repair_with_backtracking(source)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ContainerKind {
    Object,
    Array,
}

impl ContainerKind {
    fn close_char(self) -> char {
        match self {
            Self::Object => '}',
            Self::Array => ']',
        }
    }

    fn close_byte(self) -> u8 {
        match self {
            Self::Object => b'}',
            Self::Array => b']',
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Expect {
    Value,
    ObjectKeyOrClose,
    ObjectColon,
    ObjectCommaOrClose,
    ArrayValueOrClose,
    ArrayCommaOrClose,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TokenKind {
    String(u8),
    UnquotedKey,
    Number,
    Literal,
    OpenBrace,
    CloseBrace,
    OpenBracket,
    CloseBracket,
    Colon,
    Comma,
}

#[derive(Clone, Copy, Debug)]
struct OpenFrame {
    kind: ContainerKind,
    open_line: usize,
    /// Leading spaces/tabs of the line containing the opening `{` or `[`.
    indent_start: usize,
    indent_end: usize,
    /// Byte offset (in `left`) where the current member's value began (after `:` in an
    /// Object, or start of the current element in an Array), plus its line metadata.
    value_start: Option<(usize, usize, usize)>,
}

#[derive(Clone, Debug)]
struct ParserState {
    expect: Expect,
    stack: Vec<OpenFrame>,
    stack_curly: usize,
    stack_square: usize,
}

impl ParserState {
    fn new() -> Self {
        Self {
            expect: Expect::Value,
            stack: Vec::new(),
            stack_curly: 0,
            stack_square: 0,
        }
    }

    fn push_container(&mut self, frame: OpenFrame) {
        match frame.kind {
            ContainerKind::Object => {
                self.stack_curly += 1;
                self.expect = Expect::ObjectKeyOrClose;
            }
            ContainerKind::Array => {
                self.stack_square += 1;
                self.expect = Expect::ArrayValueOrClose;
            }
        }
        self.stack.push(frame);
    }

    fn pop_container(&mut self) -> Option<OpenFrame> {
        let frame = self.stack.pop()?;
        match frame.kind {
            ContainerKind::Object => self.stack_curly = self.stack_curly.saturating_sub(1),
            ContainerKind::Array => self.stack_square = self.stack_square.saturating_sub(1),
        }
        self.expect = self.expect_after_value();
        Some(frame)
    }

    fn expect_after_value(&self) -> Expect {
        match self.stack.last().map(|f| f.kind) {
            Some(ContainerKind::Object) => Expect::ObjectCommaOrClose,
            Some(ContainerKind::Array) => Expect::ArrayCommaOrClose,
            None => Expect::Done,
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct DelimiterCounts {
    open_curly: usize,
    close_curly: usize,
    open_square: usize,
    close_square: usize,
}

impl DelimiterCounts {
    fn add_byte(&mut self, b: u8) {
        match b {
            b'{' => self.open_curly += 1,
            b'}' => self.close_curly += 1,
            b'[' => self.open_square += 1,
            b']' => self.close_square += 1,
            _ => {}
        }
    }

    fn sub_byte(&mut self, b: u8) {
        match b {
            b'{' => self.open_curly = self.open_curly.saturating_sub(1),
            b'}' => self.close_curly = self.close_curly.saturating_sub(1),
            b'[' => self.open_square = self.open_square.saturating_sub(1),
            b']' => self.close_square = self.close_square.saturating_sub(1),
            _ => {}
        }
    }

    fn imbalance(&self, stack_curly: usize, stack_square: usize) -> usize {
        let curly = (stack_curly + self.open_curly).abs_diff(self.close_curly);
        let square = (stack_square + self.open_square).abs_diff(self.close_square);
        curly + square
    }
}

/// Counts structural `{`, `}`, `[`, `]` in `text`, skipping comments and quoted strings.
/// Stops quoted strings at unescaped newlines so an unclosed quote never flips parity
/// for the rest of the document.
fn count_delimiters_line_safe(text: &str) -> DelimiterCounts {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut counts = DelimiterCounts::default();

    while i < len {
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < len && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(len);
            }
            b'"' | b'\'' => {
                let delim = bytes[i];
                i += 1;
                while i < len {
                    let b = bytes[i];
                    if b == b'\\' {
                        i += 1;
                        if i < len {
                            if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                                i += 2;
                            } else {
                                i += 1;
                            }
                        }
                    } else if b == delim {
                        i += 1;
                        break;
                    } else if b == b'\n' || b == b'\r' {
                        // Unescaped newline ends the malformed string here.
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            b'{' | b'}' | b'[' | b']' => {
                counts.add_byte(bytes[i]);
                i += 1;
            }
            _ => i += 1,
        }
    }
    counts
}

#[inline]
fn is_json5_whitespace(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{FEFF}' | '\u{2028}' | '\u{2029}')
}

#[inline]
fn is_ident_start(ch: char) -> bool {
    ch.is_alphabetic() || matches!(ch, '_' | '$')
}

#[inline]
fn is_ident_continue(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$' | '\u{200C}' | '\u{200D}')
}

#[inline]
fn is_bare_literal_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$' | '+' | '-' | '.')
}

#[derive(Clone, Copy, Debug)]
struct LineCursor {
    line: usize,
    line_start: usize,
    indent_end: usize,
    at_indent: bool,
}

impl LineCursor {
    fn new(base: usize) -> Self {
        Self {
            line: 0,
            line_start: base,
            indent_end: base,
            at_indent: true,
        }
    }

    fn advance_slice(&mut self, text: &str, base_offset: usize) {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    i += 1;
                    self.line += 1;
                    self.line_start = base_offset + i;
                    self.indent_end = base_offset + i;
                    self.at_indent = true;
                }
                b'\r' => {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        i += 2;
                    } else {
                        i += 1;
                    }
                    self.line += 1;
                    self.line_start = base_offset + i;
                    self.indent_end = base_offset + i;
                    self.at_indent = true;
                }
                b' ' | b'\t' => {
                    i += 1;
                    if self.at_indent {
                        self.indent_end = base_offset + i;
                    }
                }
                _ => {
                    self.at_indent = false;
                    i += 1;
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
enum ParseError {
    UnterminatedString {
        quote_start: usize,
        delim: u8,
        break_pos: usize,
        hit_eof: bool,
        trailing_backslash: bool,
    },
    UnterminatedComment {
        comment_start: usize,
    },
    UnexpectedToken {
        pos: usize,
        expect: Expect,
    },
    UnexpectedEof {
        pos: usize,
        expect: Expect,
    },
}

enum StepResult {
    Token {
        kind: TokenKind,
        start: usize,
        end: usize,
    },
    Done,
    Error(ParseError),
}

fn skip_trivia(text: &str, pos: &mut usize) -> Result<(), ParseError> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    while *pos < len {
        let b = bytes[*pos];
        if b < 0x80 {
            match b {
                b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C => {
                    *pos += 1;
                    continue;
                }
                b'/' if bytes.get(*pos + 1) == Some(&b'/') => {
                    *pos += 2;
                    while *pos < len {
                        let cb = bytes[*pos];
                        if cb == b'\n' || cb == b'\r' {
                            break;
                        }
                        if cb >= 0x80 {
                            let ch = text[*pos..].chars().next().expect("valid utf8");
                            if matches!(ch, '\u{2028}' | '\u{2029}') {
                                break;
                            }
                            *pos += ch.len_utf8();
                        } else {
                            *pos += 1;
                        }
                    }
                    continue;
                }
                b'/' if bytes.get(*pos + 1) == Some(&b'*') => {
                    let start = *pos;
                    *pos += 2;
                    let mut closed = false;
                    while *pos + 1 < len {
                        if bytes[*pos] == b'*' && bytes[*pos + 1] == b'/' {
                            *pos += 2;
                            closed = true;
                            break;
                        }
                        *pos += 1;
                    }
                    if !closed {
                        *pos = len;
                        return Err(ParseError::UnterminatedComment {
                            comment_start: start,
                        });
                    }
                    continue;
                }
                _ => break,
            }
        } else {
            let ch = text[*pos..].chars().next().expect("valid utf8");
            if is_json5_whitespace(ch) {
                *pos += ch.len_utf8();
                continue;
            }
            break;
        }
    }
    Ok(())
}

fn parse_string_token(text: &str, pos: &mut usize) -> Result<u8, ParseError> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let quote_start = *pos;
    let delim = bytes[*pos];
    *pos += 1;

    while *pos < len {
        let b = bytes[*pos];
        if b == delim {
            *pos += 1;
            return Ok(delim);
        }
        if b == b'\\' {
            let Some(&next) = bytes.get(*pos + 1) else {
                *pos = len;
                return Err(ParseError::UnterminatedString {
                    quote_start,
                    delim,
                    break_pos: len,
                    hit_eof: true,
                    trailing_backslash: true,
                });
            };
            *pos += 2;
            match next {
                b'\r' => {
                    if bytes.get(*pos) == Some(&b'\n') {
                        *pos += 1;
                    }
                }
                b'\n' => {}
                _ if next >= 0x80 => {
                    // Advance to full UTF-8 char boundary.
                    let ch = text[*pos - 1..].chars().next().expect("valid utf8");
                    *pos = (*pos - 1) + ch.len_utf8();
                }
                _ => {}
            }
            continue;
        }
        if b == b'\n' || b == b'\r' {
            return Err(ParseError::UnterminatedString {
                quote_start,
                delim,
                break_pos: *pos,
                hit_eof: false,
                trailing_backslash: false,
            });
        }
        if b >= 0x80 {
            let ch = text[*pos..].chars().next().expect("valid utf8");
            *pos += ch.len_utf8();
        } else {
            *pos += 1;
        }
    }

    Err(ParseError::UnterminatedString {
        quote_start,
        delim,
        break_pos: len,
        hit_eof: true,
        trailing_backslash: false,
    })
}

fn parse_unquoted_ident(text: &str, pos: &mut usize) -> bool {
    let start = *pos;
    let bytes = text.as_bytes();
    let len = bytes.len();
    if *pos >= len {
        return false;
    }

    // First char: identifier start or `\uHHHH`
    if bytes[*pos] == b'\\' {
        if !consume_unicode_escape(bytes, pos) {
            return false;
        }
    } else {
        let ch = text[*pos..].chars().next().expect("valid utf8");
        if !is_ident_start(ch) {
            return false;
        }
        *pos += ch.len_utf8();
    }

    while *pos < len {
        if bytes[*pos] == b'\\' {
            let save = *pos;
            if !consume_unicode_escape(bytes, pos) {
                *pos = save;
                break;
            }
        } else {
            let ch = text[*pos..].chars().next().expect("valid utf8");
            if !is_ident_continue(ch) {
                break;
            }
            *pos += ch.len_utf8();
        }
    }
    *pos > start
}

fn consume_unicode_escape(bytes: &[u8], pos: &mut usize) -> bool {
    if *pos + 6 <= bytes.len()
        && bytes[*pos] == b'\\'
        && bytes[*pos + 1] == b'u'
        && bytes[*pos + 2..*pos + 6]
            .iter()
            .all(u8::is_ascii_hexdigit)
    {
        *pos += 6;
        true
    } else {
        false
    }
}

fn is_token_boundary_after_literal(text: &str, pos: usize) -> bool {
    let bytes = text.as_bytes();
    match bytes.get(pos) {
        None => true,
        Some(&b) if b < 0x80 => !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'$' | b'.'),
        Some(_) => {
            let ch = text[pos..].chars().next().expect("valid utf8");
            !is_ident_continue(ch)
        }
    }
}

fn parse_number_token(text: &str, pos: &mut usize) -> bool {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let start = *pos;
    if *pos >= len {
        return false;
    }

    if matches!(bytes[*pos], b'+' | b'-') {
        *pos += 1;
        if *pos >= len {
            *pos = start;
            return false;
        }
    }

    let nb = bytes[*pos];
    if nb == b'I' {
        if bytes[*pos..].starts_with(b"Infinity") && is_token_boundary_after_literal(text, *pos + 8)
        {
            *pos += 8;
            return true;
        }
        *pos = start;
        return false;
    }
    if nb == b'N' {
        if bytes[*pos..].starts_with(b"NaN") && is_token_boundary_after_literal(text, *pos + 3) {
            *pos += 3;
            return true;
        }
        *pos = start;
        return false;
    }
    if nb == b'0' && matches!(bytes.get(*pos + 1), Some(b'x' | b'X')) {
        *pos += 2;
        let hex_start = *pos;
        while *pos < len && bytes[*pos].is_ascii_hexdigit() {
            *pos += 1;
        }
        if *pos > hex_start && is_token_boundary_after_literal(text, *pos) {
            return true;
        }
        *pos = start;
        return false;
    }
    if nb == b'.' {
        *pos += 1;
        let frac_start = *pos;
        while *pos < len && bytes[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos == frac_start {
            *pos = start;
            return false;
        }
    } else if nb.is_ascii_digit() {
        if nb == b'0' {
            *pos += 1;
            if *pos < len && bytes[*pos].is_ascii_digit() {
                *pos = start;
                return false;
            }
        } else {
            *pos += 1;
            while *pos < len && bytes[*pos].is_ascii_digit() {
                *pos += 1;
            }
        }
        if *pos < len && bytes[*pos] == b'.' {
            *pos += 1;
            while *pos < len && bytes[*pos].is_ascii_digit() {
                *pos += 1;
            }
        }
    } else {
        *pos = start;
        return false;
    }

    if *pos < len && matches!(bytes[*pos], b'e' | b'E') {
        *pos += 1;
        if *pos < len && matches!(bytes[*pos], b'+' | b'-') {
            *pos += 1;
        }
        let exp_start = *pos;
        while *pos < len && bytes[*pos].is_ascii_digit() {
            *pos += 1;
        }
        if *pos == exp_start {
            *pos = start;
            return false;
        }
    }

    if is_token_boundary_after_literal(text, *pos) {
        true
    } else {
        *pos = start;
        false
    }
}

fn step_one_token(
    text: &str,
    pos: &mut usize,
    state: &mut ParserState,
    open_line: usize,
    indent_start: usize,
    indent_end: usize,
) -> StepResult {
    if let Err(err) = skip_trivia(text, pos) {
        return StepResult::Error(err);
    }
    let bytes = text.as_bytes();
    let len = bytes.len();

    if state.expect == Expect::Done {
        if *pos == len {
            return StepResult::Done;
        }
        return StepResult::Error(ParseError::UnexpectedToken {
            pos: *pos,
            expect: Expect::Done,
        });
    }

    if *pos >= len {
        return StepResult::Error(ParseError::UnexpectedEof {
            pos: *pos,
            expect: state.expect,
        });
    }

    let start = *pos;
    let b = bytes[start];

    match state.expect {
        Expect::ObjectKeyOrClose => {
            if b == b'}' {
                if state.stack.last().map(|f| f.kind) != Some(ContainerKind::Object) {
                    return StepResult::Error(ParseError::UnexpectedToken {
                        pos: start,
                        expect: state.expect,
                    });
                }
                *pos += 1;
                state.pop_container();
                StepResult::Token {
                    kind: TokenKind::CloseBrace,
                    start,
                    end: *pos,
                }
            } else if b == b'"' || b == b'\'' {
                match parse_string_token(text, pos) {
                    Ok(delim) => {
                        state.expect = Expect::ObjectColon;
                        StepResult::Token {
                            kind: TokenKind::String(delim),
                            start,
                            end: *pos,
                        }
                    }
                    Err(err) => StepResult::Error(err),
                }
            } else if parse_unquoted_ident(text, pos) {
                state.expect = Expect::ObjectColon;
                StepResult::Token {
                    kind: TokenKind::UnquotedKey,
                    start,
                    end: *pos,
                }
            } else {
                StepResult::Error(ParseError::UnexpectedToken {
                    pos: start,
                    expect: state.expect,
                })
            }
        }
        Expect::ObjectColon => {
            if b == b':' {
                *pos += 1;
                state.expect = Expect::Value;
                StepResult::Token {
                    kind: TokenKind::Colon,
                    start,
                    end: *pos,
                }
            } else {
                StepResult::Error(ParseError::UnexpectedToken {
                    pos: start,
                    expect: state.expect,
                })
            }
        }
        Expect::ObjectCommaOrClose => {
            if b == b',' {
                *pos += 1;
                state.expect = Expect::ObjectKeyOrClose;
                StepResult::Token {
                    kind: TokenKind::Comma,
                    start,
                    end: *pos,
                }
            } else if b == b'}' {
                if state.stack.last().map(|f| f.kind) != Some(ContainerKind::Object) {
                    return StepResult::Error(ParseError::UnexpectedToken {
                        pos: start,
                        expect: state.expect,
                    });
                }
                *pos += 1;
                state.pop_container();
                StepResult::Token {
                    kind: TokenKind::CloseBrace,
                    start,
                    end: *pos,
                }
            } else {
                StepResult::Error(ParseError::UnexpectedToken {
                    pos: start,
                    expect: state.expect,
                })
            }
        }
        Expect::ArrayValueOrClose => {
            if b == b']' {
                if state.stack.last().map(|f| f.kind) != Some(ContainerKind::Array) {
                    return StepResult::Error(ParseError::UnexpectedToken {
                        pos: start,
                        expect: state.expect,
                    });
                }
                *pos += 1;
                state.pop_container();
                StepResult::Token {
                    kind: TokenKind::CloseBracket,
                    start,
                    end: *pos,
                }
            } else {
                let saved_expect = state.expect;
                state.expect = Expect::Value;
                match step_value(text, pos, state, open_line, indent_start, indent_end) {
                    StepResult::Error(ParseError::UnexpectedToken { pos: ep, .. }) => {
                        state.expect = saved_expect;
                        StepResult::Error(ParseError::UnexpectedToken {
                            pos: ep,
                            expect: saved_expect,
                        })
                    }
                    StepResult::Error(err) => {
                        state.expect = saved_expect;
                        StepResult::Error(err)
                    }
                    ok => ok,
                }
            }
        }
        Expect::ArrayCommaOrClose => {
            if b == b',' {
                *pos += 1;
                state.expect = Expect::ArrayValueOrClose;
                StepResult::Token {
                    kind: TokenKind::Comma,
                    start,
                    end: *pos,
                }
            } else if b == b']' {
                if state.stack.last().map(|f| f.kind) != Some(ContainerKind::Array) {
                    return StepResult::Error(ParseError::UnexpectedToken {
                        pos: start,
                        expect: state.expect,
                    });
                }
                *pos += 1;
                state.pop_container();
                StepResult::Token {
                    kind: TokenKind::CloseBracket,
                    start,
                    end: *pos,
                }
            } else {
                StepResult::Error(ParseError::UnexpectedToken {
                    pos: start,
                    expect: state.expect,
                })
            }
        }
        Expect::Value => step_value(text, pos, state, open_line, indent_start, indent_end),
        Expect::Done => unreachable!(),
    }
}

fn step_value(
    text: &str,
    pos: &mut usize,
    state: &mut ParserState,
    open_line: usize,
    indent_start: usize,
    indent_end: usize,
) -> StepResult {
    let bytes = text.as_bytes();
    let start = *pos;
    let b = bytes[start];
    match b {
        b'{' => {
            *pos += 1;
            state.push_container(OpenFrame {
                kind: ContainerKind::Object,
                open_line,
                indent_start,
                indent_end,
                value_start: None,
            });
            StepResult::Token {
                kind: TokenKind::OpenBrace,
                start,
                end: *pos,
            }
        }
        b'[' => {
            *pos += 1;
            state.push_container(OpenFrame {
                kind: ContainerKind::Array,
                open_line,
                indent_start,
                indent_end,
                value_start: None,
            });
            StepResult::Token {
                kind: TokenKind::OpenBracket,
                start,
                end: *pos,
            }
        }
        b'"' | b'\'' => match parse_string_token(text, pos) {
            Ok(delim) => {
                state.expect = state.expect_after_value();
                StepResult::Token {
                    kind: TokenKind::String(delim),
                    start,
                    end: *pos,
                }
            }
            Err(err) => StepResult::Error(err),
        },
        b't' if bytes[start..].starts_with(b"true")
            && is_token_boundary_after_literal(text, start + 4) =>
        {
            *pos = start + 4;
            state.expect = state.expect_after_value();
            StepResult::Token {
                kind: TokenKind::Literal,
                start,
                end: *pos,
            }
        }
        b'f' if bytes[start..].starts_with(b"false")
            && is_token_boundary_after_literal(text, start + 5) =>
        {
            *pos = start + 5;
            state.expect = state.expect_after_value();
            StepResult::Token {
                kind: TokenKind::Literal,
                start,
                end: *pos,
            }
        }
        b'n' if bytes[start..].starts_with(b"null")
            && is_token_boundary_after_literal(text, start + 4) =>
        {
            *pos = start + 4;
            state.expect = state.expect_after_value();
            StepResult::Token {
                kind: TokenKind::Literal,
                start,
                end: *pos,
            }
        }
        b'+' | b'-' | b'0'..=b'9' | b'.' | b'I' | b'N' if parse_number_token(text, pos) => {
            state.expect = state.expect_after_value();
            StepResult::Token {
                kind: TokenKind::Number,
                start,
                end: *pos,
            }
        }
        _ => StepResult::Error(ParseError::UnexpectedToken {
            pos: start,
            expect: Expect::Value,
        }),
    }
}

fn is_valid_json5(source: &str) -> bool {
    let mut pos = 0usize;
    if skip_trivia(source, &mut pos).is_err() {
        return false;
    }
    if pos == source.len() {
        // Blank or comment-only documents are preserved unchanged.
        return true;
    }
    let mut state = ParserState::new();
    loop {
        match step_one_token(source, &mut pos, &mut state, 0, 0, 0) {
            StepResult::Token { .. } => {}
            StepResult::Done => return true,
            StepResult::Error(_) => return false,
        }
    }
}

#[derive(Clone, Debug)]
struct Checkpoint {
    token_start: usize,
    token_end: usize,
    state_before: ParserState,
    kind: TokenKind,
    line: usize,
    line_start: usize,
    indent_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocalPatch {
    start: usize,
    end: usize,
    text: String,
}

#[derive(Clone, Debug)]
struct Candidate {
    /// Patches in `orig_win` coordinates (sorted, non-overlapping).
    patches: Vec<LocalPatch>,
    /// Index in `win_checkpoints` (or `None` to start from `err_state` at `err_pos`).
    resume_from_pos: usize,
    resume_state: ParserState,
    cost: i32,
    distance: usize,
    /// Optional change to global remaining delimiter counts if patch modifies bytes before `win_end`.
    delim_delta: (isize, isize, isize, isize),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct CandidateScore {
    clean_eof: bool,
    clean_window: bool,
    orig_pos_reached: usize,
    neg_imbalance: i32,
    neg_cost: i32,
    neg_distance: i32,
}

fn map_patched_pos_to_orig(patched_pos: usize, patches: &[LocalPatch]) -> usize {
    let mut delta: isize = 0;
    for patch in patches {
        let new_start = (patch.start as isize + delta) as usize;
        let new_end = new_start + patch.text.len();
        if patched_pos <= new_start {
            return (patched_pos as isize - delta).max(0) as usize;
        }
        if patched_pos < new_end {
            return patch.start;
        }
        delta += patch.text.len() as isize - (patch.end - patch.start) as isize;
    }
    (patched_pos as isize - delta).max(0) as usize
}

#[derive(Clone, Debug)]
struct SimOutcome {
    score: CandidateScore,
    hit_error: Option<(ParseError, usize, ParserState, Vec<Checkpoint>)>,
}

fn detect_newline(source: &str) -> &'static str {
    let bytes = source.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            return "\r\n";
        }
        if bytes[i] == b'\n' {
            return "\n";
        }
    }
    "\n"
}

fn take_window_bytes(right: &str, max_bytes: usize) -> usize {
    if right.len() <= max_bytes {
        return right.len();
    }
    let mut end = max_bytes;
    while end > 0 && !right.is_char_boundary(end) {
        end -= 1;
    }
    // Extend slightly to end of current line so we don't slice mid-token.
    let bytes = right.as_bytes();
    let limit = (end + 1024).min(right.len());
    while end < limit && !matches!(bytes[end], b'\n' | b'\r') {
        end += 1;
    }
    while end < right.len() && !right.is_char_boundary(end) {
        end += 1;
    }
    end
}

fn apply_patches_to_buf(orig: &str, patches: &[LocalPatch], out: &mut String) {
    out.clear();
    let mut cursor = 0usize;
    for patch in patches {
        if patch.start > cursor {
            out.push_str(&orig[cursor..patch.start]);
        }
        out.push_str(&patch.text);
        cursor = patch.end;
    }
    if cursor < orig.len() {
        out.push_str(&orig[cursor..]);
    }
}

fn delim_delta_of_patch(orig: &str, patch: &LocalPatch) -> (isize, isize, isize, isize) {
    let mut d = (0isize, 0isize, 0isize, 0isize);
    for &b in &orig.as_bytes()[patch.start..patch.end] {
        match b {
            b'{' => d.0 -= 1,
            b'}' => d.1 -= 1,
            b'[' => d.2 -= 1,
            b']' => d.3 -= 1,
            _ => {}
        }
    }
    for &b in patch.text.as_bytes() {
        match b {
            b'{' => d.0 += 1,
            b'}' => d.1 += 1,
            b'[' => d.2 += 1,
            b']' => d.3 += 1,
            _ => {}
        }
    }
    d
}

fn add_delim_deltas(
    a: (isize, isize, isize, isize),
    b: (isize, isize, isize, isize),
) -> (isize, isize, isize, isize) {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2, a.3 + b.3)
}

fn simulate_candidate(
    orig_win: &str,
    win_reaches_eof: bool,
    err_pos_in_win: usize,
    cand: &Candidate,
    rem_after_err: DelimiterCounts,
    scratch: &mut String,
    capture_next_error: bool,
) -> SimOutcome {
    apply_patches_to_buf(orig_win, &cand.patches, scratch);

    let mut pos = cand.resume_from_pos;
    let mut state = cand.resume_state.clone();
    let mut tokens_ok = 0usize;
    let mut checkpoints = if capture_next_error {
        Vec::with_capacity(16)
    } else {
        Vec::new()
    };

    // Track remaining delimiters delta for bytes between err_pos_in_win and pos.
    let mut rem = rem_after_err;
    // Account for any delimiters inside orig_win[resume..err_pos] that will be re-parsed.
    if cand.resume_from_pos < err_pos_in_win {
        let back_counts = count_delimiters_line_safe(&orig_win[cand.resume_from_pos..err_pos_in_win]);
        rem.open_curly += back_counts.open_curly;
        rem.close_curly += back_counts.close_curly;
        rem.open_square += back_counts.open_square;
        rem.close_square += back_counts.close_square;
    }
    // Account for delimiters added/removed by the candidate's patches.
    let d = cand.delim_delta;
    rem.open_curly = rem.open_curly.saturating_add_signed(d.0);
    rem.close_curly = rem.close_curly.saturating_add_signed(d.1);
    rem.open_square = rem.open_square.saturating_add_signed(d.2);
    rem.close_square = rem.close_square.saturating_add_signed(d.3);

    let mut clean_eof = false;
    let mut clean_window = false;
    let mut hit_error = None;

    while tokens_ok < LOOKAHEAD_TOKENS {
        let state_before = state.clone();
        match step_one_token(scratch, &mut pos, &mut state, 0, 0, 0) {
            StepResult::Token { kind, start, end } => {
                match kind {
                    TokenKind::OpenBrace => rem.sub_byte(b'{'),
                    TokenKind::CloseBrace => rem.sub_byte(b'}'),
                    TokenKind::OpenBracket => rem.sub_byte(b'['),
                    TokenKind::CloseBracket => rem.sub_byte(b']'),
                    _ => {}
                }
                tokens_ok += 1;
                if capture_next_error {
                    checkpoints.push(Checkpoint {
                        token_start: start,
                        token_end: end,
                        state_before,
                        kind,
                        line: 0,
                        line_start: 0,
                        indent_end: 0,
                    });
                }
            }
            StepResult::Done => {
                if win_reaches_eof {
                    clean_eof = true;
                    clean_window = true;
                } else {
                    clean_window = true;
                }
                break;
            }
            StepResult::Error(err) => {
                // If we hit EOF of a truncated lookahead window (not actual document EOF),
                // treat reaching the end of the window cleanly as a clean window!
                if !win_reaches_eof {
                    let near_end = match &err {
                        ParseError::UnexpectedEof { .. } => true,
                        ParseError::UnterminatedString { hit_eof: true, .. } => true,
                        ParseError::UnterminatedComment { .. } => true,
                        ParseError::UnexpectedToken { pos: ep, .. } => *ep + 16 >= scratch.len(),
                        _ => false,
                    };
                    if near_end && tokens_ok >= 2 {
                        clean_window = true;
                        break;
                    }
                }
                if capture_next_error {
                    hit_error = Some((err, pos, state.clone(), checkpoints));
                }
                break;
            }
        }
    }

    if tokens_ok >= LOOKAHEAD_TOKENS {
        clean_window = true;
    }

    let orig_pos_reached = map_patched_pos_to_orig(pos, &cand.patches);
    let imbalance = rem.imbalance(state.stack_curly, state.stack_square) as i32;

    SimOutcome {
        score: CandidateScore {
            clean_eof,
            clean_window,
            orig_pos_reached,
            neg_imbalance: -imbalance,
            neg_cost: -cand.cost,
            neg_distance: -(cand.distance as i32),
        },
        hit_error,
    }
}

fn find_quote_ahead_on_line(text: &str, start: usize, limit: usize) -> Option<u8> {
    let bytes = text.as_bytes();
    let end = (start + limit).min(bytes.len());
    let mut i = start;
    let mut escaped = false;
    while i < end {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'\n' || b == b'\r' {
            break;
        }
        if b == b'"' || b == b'\'' {
            return Some(b);
        }
        i += 1;
    }
    None
}

fn multiline_closer_insert_pos(text: &str, start: usize, at_eof: bool) -> usize {
    let bytes = text.as_bytes();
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

/// Scans backwards from `limit` inside a string to find candidate positions for a missing
/// closing quote before structural punctuation (`,`, `:`, `}`, `]`) or whitespace.
fn collect_string_split_positions(text: &str, str_start: usize, str_content_end: usize) -> Vec<usize> {
    let bytes = text.as_bytes();
    let mut positions = Vec::new();
    let body_start = str_start + 1;
    if str_content_end <= body_start {
        return positions;
    }

    // 1. Scan backwards from `str_content_end` across trailing spaces/tabs and structural delimiters.
    let mut p = str_content_end;
    while p > body_start && matches!(bytes[p - 1], b' ' | b'\t') {
        p -= 1;
    }
    if p < str_content_end && !positions.contains(&p) {
        positions.push(p);
    }
    let mut scan = p;
    while scan > body_start {
        let prev_b = bytes[scan - 1];
        if matches!(prev_b, b',' | b':' | b'}' | b']' | b'{' | b'[') {
            scan -= 1;
            // Also skip any horizontal spaces before the delimiter? Usually quote goes right before delimiter.
            if !positions.contains(&scan) {
                positions.push(scan);
            }
            let mut trimmed = scan;
            while trimmed > body_start && matches!(bytes[trimmed - 1], b' ' | b'\t') {
                trimmed -= 1;
            }
            if trimmed < scan && !positions.contains(&trimmed) {
                positions.push(trimmed);
            }
        } else {
            break;
        }
    }

    // 2. Scan earlier inside the string (up to 256 bytes back) for `,` / `:` / `}` / `]` boundaries
    //    followed by whitespace/token, e.g. `["foo, 123, "bar"]` or `{"a "x"}`.
    let scan_from = str_content_end.saturating_sub(256).max(body_start);
    let mut i = str_content_end;
    let mut extra = 0usize;
    while i > scan_from && extra < 8 {
        i -= 1;
        if i > body_start && bytes[i - 1] == b'\\' {
            continue;
        }
        if matches!(bytes[i], b',' | b':' | b'}' | b']') {
            if !positions.contains(&i) {
                positions.push(i);
                extra += 1;
            }
        }
    }

    // 3. First whitespace boundary after an identifier-like prefix (handles `{"a 1, "b": 2}`
    //    where closing `"` AND `:` were both removed from `"a": 1`).
    let mut w = body_start;
    let w_limit = (body_start + 64).min(str_content_end);
    while w < w_limit && !matches!(bytes[w], b' ' | b'\t' | b',' | b':' | b'}' | b']') {
        w += 1;
    }
    if w > body_start && w < str_content_end && !positions.contains(&w) {
        positions.push(w);
    }

    // 4. Empty string missing its second quote (`"empty": ",\n`): insert right after opening quote.
    if str_content_end > body_start && !positions.contains(&body_start) {
        positions.push(body_start);
    }

    positions
}

/// Checks whether a newline-broken unquoted identifier key exists starting at `start`
/// (e.g. `first_\n  name: "Alice"`). Returns `(end_before_colon, joined_ident)`.
fn scan_broken_unquoted_key(text: &str, start: usize) -> Option<(usize, String)> {
    let mut pos = start;
    let first_ch = text[pos..].chars().next()?;
    if !is_ident_start(first_ch) {
        return None;
    }
    let seg0_start = pos;
    pos += first_ch.len_utf8();
    while pos < text.len() {
        let ch = text[pos..].chars().next().expect("valid utf8");
        if !is_ident_continue(ch) {
            break;
        }
        pos += ch.len_utf8();
    }
    let mut joined = text[seg0_start..pos].to_owned();
    let mut saw_newline = false;

    loop {
        let ws_start = pos;
        let mut gap_nl = false;
        while pos < text.len() {
            let ch = text[pos..].chars().next().expect("valid utf8");
            if matches!(ch, '\r' | '\n') {
                gap_nl = true;
                pos += ch.len_utf8();
            } else if ch == ' ' || ch == '\t' {
                pos += 1;
            } else {
                break;
            }
        }
        if !gap_nl {
            if saw_newline && text[pos..].starts_with(':') {
                return Some((ws_start, joined));
            }
            return None;
        }
        let next_ch = text[pos..].chars().next()?;
        if !is_ident_continue(next_ch) {
            return None;
        }
        saw_newline = true;
        let seg_start = pos;
        pos += next_ch.len_utf8();
        while pos < text.len() {
            let ch = text[pos..].chars().next().expect("valid utf8");
            if !is_ident_continue(ch) {
                break;
            }
            pos += ch.len_utf8();
        }
        joined.push_str(&text[seg_start..pos]);
    }
}

/// Checks whether `text[start..]` is a newline-broken JSON5 bare literal
/// (e.g., `+Inf\ninity`, `0xde\ncaf`, `tr\nue`, `1e\n+10`, `.\n5`) where at least
/// one segment is NOT a standalone valid JSON5 literal (so we never corrupt `[1\n2]`
/// into `[12]` instead of `[1,\n2]`).
fn scan_broken_bare_literal(text: &str, start: usize) -> Option<(usize, String)> {
    let mut pos = start;
    let seg0_end = scan_bare_segment(text, pos);
    if seg0_end == pos {
        return None;
    }
    let mut segs = vec![(start, seg0_end)];
    pos = seg0_end;
    let mut best: Option<(usize, usize)> = None;

    for _ in 0..6 {
        let mut gap_nl = false;
        while pos < text.len() {
            let ch = text[pos..].chars().next().expect("valid utf8");
            if matches!(ch, '\r' | '\n') {
                gap_nl = true;
                pos += ch.len_utf8();
            } else if ch == ' ' || ch == '\t' {
                pos += 1;
            } else {
                break;
            }
        }
        if !gap_nl {
            break;
        }
        let seg_start = pos;
        let seg_end = scan_bare_segment(text, seg_start);
        if seg_end == seg_start {
            break;
        }
        // Do not merge into a key on the following line.
        let mut after = seg_end;
        while after < text.len() && matches!(text.as_bytes()[after], b' ' | b'\t') {
            after += 1;
        }
        if text[after..].starts_with(':') {
            break;
        }
        segs.push((seg_start, seg_end));
        pos = seg_end;

        let candidate: String = segs.iter().map(|&(s, e)| &text[s..e]).collect();
        if is_valid_bare_value(&candidate) {
            // Only join if at least one segment is NOT itself a standalone valid bare value
            // (so `[1\n2]` inserts a comma rather than merging into `12`, while `0xde\ncaf`,
            // `0\nxdecaf`, `tr\nue`, `1e\n+10`, `+Inf\ninity`, `.\n5` all join cleanly!).
            let any_invalid_piece = segs
                .iter()
                .any(|&(s, e)| !is_valid_bare_value(&text[s..e]));
            if any_invalid_piece {
                best = Some((seg_end, segs.len()));
            }
        }
    }

    let (end_pos, count) = best?;
    let joined: String = segs[..count].iter().map(|&(s, e)| &text[s..e]).collect();
    Some((end_pos, joined))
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

fn is_valid_bare_value(s: &str) -> bool {
    if matches!(s, "true" | "false" | "null") {
        return true;
    }
    let mut p = 0usize;
    parse_number_token(s, &mut p) && p == s.len()
}

fn push_candidate(
    candidates: &mut Vec<Candidate>,
    orig_win: &str,
    patch: LocalPatch,
    resume_from_pos: usize,
    resume_state: ParserState,
    cost: i32,
    distance: usize,
) {
    if patch.start > orig_win.len()
        || patch.end > orig_win.len()
        || patch.start > patch.end
        || !orig_win.is_char_boundary(patch.start)
        || !orig_win.is_char_boundary(patch.end)
    {
        return;
    }
    // Deduplicate identical single-patch candidates keeping lowest cost.
    if let Some(existing) = candidates.iter_mut().find(|c| {
        c.patches.len() == 1
            && c.patches[0] == patch
            && c.resume_from_pos == resume_from_pos
    }) {
        if cost < existing.cost {
            existing.cost = cost;
            existing.distance = distance;
        }
        return;
    }
    let delim_delta = delim_delta_of_patch(orig_win, &patch);
    candidates.push(Candidate {
        patches: vec![patch],
        resume_from_pos,
        resume_state,
        cost,
        distance,
        delim_delta,
    });
}

fn format_closing_bracket(
    orig_win: &str,
    frame: &OpenFrame,
    anchor: usize,
    prev_line: usize,
    prev_end_in_win: usize,
    newline: &str,
    at_eof: bool,
    source_full_left: &str,
) -> (usize, String) {
    let close = frame.kind.close_char();
    if prev_line > frame.open_line {
        let indent = if frame.indent_start <= frame.indent_end
            && frame.indent_end <= source_full_left.len()
        {
            &source_full_left[frame.indent_start..frame.indent_end]
        } else {
            ""
        };
        let insert_pos = multiline_closer_insert_pos(orig_win, prev_end_in_win, at_eof);
        let mut s = String::with_capacity(newline.len() + indent.len() + 1);
        s.push_str(newline);
        s.push_str(indent);
        s.push(close);
        let _ = anchor;
        (insert_pos, s)
    } else {
        (prev_end_in_win, close.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn generate_candidates(
    orig_win: &str,
    err: &ParseError,
    err_pos: usize,
    err_state: &ParserState,
    checkpoints: &[Checkpoint],
    newline: &str,
    anchor: usize,
    full_left: &str,
    win_reaches_eof: bool,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    let bytes = orig_win.as_bytes();
    let prev = checkpoints.last();

    match err {
        ParseError::UnterminatedString {
            quote_start,
            delim,
            break_pos,
            hit_eof,
            trailing_backslash,
        } => {
            let q = *delim as char;
            let resume_pos = *quote_start;
            let resume_state = err_state.clone();

            if *hit_eof {
                // 1. Truncated string at EOF (with optional trailing backslash escape fix).
                let insert_text = if *trailing_backslash {
                    format!("\\{q}")
                } else {
                    q.to_string()
                };
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: *break_pos,
                        end: *break_pos,
                        text: insert_text,
                    },
                    resume_pos,
                    resume_state.clone(),
                    10,
                    0,
                );
                // 2. Also check if closing `}` / `]` / `,` got swallowed before EOF (e.g. `{"a": "foo}`).
                for split_pos in collect_string_split_positions(orig_win, *quote_start, *break_pos)
                {
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: split_pos,
                            end: split_pos,
                            text: q.to_string(),
                        },
                        resume_pos,
                        resume_state.clone(),
                        10,
                        break_pos.saturating_sub(split_pos),
                    );
                }
            } else {
                // Hit raw `\r` or `\n` at `break_pos` inside a quoted string!
                // A. Missing closing quote before trailing punctuation (e.g. `"target.exe,\n`)
                //    or before end of line (e.g. `"target.exe\n`).
                for split_pos in collect_string_split_positions(orig_win, *quote_start, *break_pos)
                {
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: split_pos,
                            end: split_pos,
                            text: q.to_string(),
                        },
                        resume_pos,
                        resume_state.clone(),
                        10,
                        break_pos.saturating_sub(split_pos),
                    );
                }
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: *break_pos,
                        end: *break_pos,
                        text: q.to_string(),
                    },
                    resume_pos,
                    resume_state.clone(),
                    10,
                    0,
                );

                // B. Genuine raw newline(s) inside a string literal (e.g. `{"k\ney": "hello\nworld"}`).
                let nl_end = if bytes.get(*break_pos) == Some(&b'\r')
                    && bytes.get(*break_pos + 1) == Some(&b'\n')
                {
                    *break_pos + 2
                } else {
                    (*break_pos + 1).min(orig_win.len())
                };
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: *break_pos,
                        end: nl_end,
                        text: String::new(),
                    },
                    resume_pos,
                    resume_state.clone(),
                    11,
                    0,
                );

                // Also strip multiple raw newlines within the same string if it closes cleanly
                // within a short span (e.g. `'a\r\nb\rc'`).
                let mut multi_patches = Vec::new();
                let mut scan = *break_pos;
                let mut esc = false;
                let mut closed = false;
                let scan_limit = (*break_pos + 1024).min(orig_win.len());
                while scan < scan_limit && multi_patches.len() < 8 {
                    let b = bytes[scan];
                    if esc {
                        esc = false;
                        scan += 1;
                        continue;
                    }
                    if b == b'\\' {
                        esc = true;
                        scan += 1;
                        continue;
                    }
                    if b == *delim {
                        closed = true;
                        break;
                    }
                    if b == b'\r' || b == b'\n' {
                        let e = if b == b'\r' && bytes.get(scan + 1) == Some(&b'\n') {
                            scan + 2
                        } else {
                            scan + 1
                        };
                        multi_patches.push(LocalPatch {
                            start: scan,
                            end: e,
                            text: String::new(),
                        });
                        scan = e;
                        continue;
                    }
                    scan += 1;
                }
                if closed && multi_patches.len() > 1 {
                    let cost = 11 + (multi_patches.len() as i32 - 1);
                    out.push(Candidate {
                        patches: multi_patches,
                        resume_from_pos: resume_pos,
                        resume_state,
                        cost,
                        distance: 0,
                        delim_delta: (0, 0, 0, 0),
                    });
                }
            }
            return out;
        }

        ParseError::UnterminatedComment { comment_start } => {
            push_candidate(
                &mut out,
                orig_win,
                LocalPatch {
                    start: orig_win.len(),
                    end: orig_win.len(),
                    text: "*/".to_owned(),
                },
                *comment_start,
                err_state.clone(),
                12,
                0,
            );
            return out;
        }

        ParseError::UnexpectedEof { pos, expect } => {
            if !err_state.stack.is_empty() {
                // Close all open containers cleanly at EOF (with multiline indentation!).
                let prev_end = prev.map(|c| c.token_end).unwrap_or(*pos);
                let prev_line = prev.map(|c| c.line).unwrap_or(0);
                let mut closers = String::new();
                for frame in err_state.stack.iter().rev() {
                    if prev_line > frame.open_line {
                        let indent = if frame.indent_start <= frame.indent_end
                            && frame.indent_end <= full_left.len()
                        {
                            &full_left[frame.indent_start..frame.indent_end]
                        } else {
                            ""
                        };
                        closers.push_str(newline);
                        closers.push_str(indent);
                    }
                    closers.push(frame.kind.close_char());
                }
                let insert_pos = if closers.starts_with(['\n', '\r']) {
                    multiline_closer_insert_pos(orig_win, prev_end, true)
                } else {
                    prev_end
                };
                // If truncated right after `:` (e.g. `{"a":`), insert `null` before closing.
                let text = if *expect == Expect::Value && prev.is_some_and(|c| c.kind == TokenKind::Colon)
                {
                    format!(" null{closers}")
                } else {
                    closers
                };
                let (resume_pos, resume_state) = prev
                    .map(|c| (c.token_start, c.state_before.clone()))
                    .unwrap_or((*pos, err_state.clone()));
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: insert_pos,
                        end: insert_pos,
                        text,
                    },
                    resume_pos,
                    resume_state,
                    10,
                    0,
                );
            }
            return out;
        }

        ParseError::UnexpectedToken { pos, expect } => {
            let pos = *pos;
            let expect = *expect;
            let b = bytes[pos];

            // --- 1. Insert missing comma `,` (and `, [` / `, {` when a container is unclosed) ---
            if matches!(expect, Expect::ObjectCommaOrClose | Expect::ArrayCommaOrClose) {
                let insert_pos = prev.map(|c| c.token_end).unwrap_or(pos);
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: insert_pos,
                        end: insert_pos,
                        text: ",".to_owned(),
                    },
                    insert_pos,
                    err_state.clone(),
                    10,
                    pos.saturating_sub(insert_pos),
                );
                // Adjacent missing `,` + `[` or `,` + `{` (e.g. `[[1, 2] 3, 4]]` -> `[[1, 2], [3, 4]]`).
                if expect == Expect::ArrayCommaOrClose && !matches!(b, b']' | b'}' | b',' | b':') {
                    for open_ch in ['[', '{'] {
                        let patches = if insert_pos == pos {
                            vec![LocalPatch {
                                start: pos,
                                end: pos,
                                text: format!(",{open_ch}"),
                            }]
                        } else {
                            vec![
                                LocalPatch {
                                    start: insert_pos,
                                    end: insert_pos,
                                    text: ",".to_owned(),
                                },
                                LocalPatch {
                                    start: pos,
                                    end: pos,
                                    text: open_ch.to_string(),
                                },
                            ]
                        };
                        let delim_delta = if open_ch == '[' {
                            (0, 0, 1, 0)
                        } else {
                            (1, 0, 0, 0)
                        };
                        out.push(Candidate {
                            patches,
                            resume_from_pos: insert_pos,
                            resume_state: err_state.clone(),
                            cost: 18,
                            distance: pos.saturating_sub(insert_pos),
                            delim_delta,
                        });
                    }
                }
            }

            // --- 2. Insert missing colon `:` ---
            if expect == Expect::ObjectColon {
                let insert_pos = prev.map(|c| c.token_end).unwrap_or(pos);
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: insert_pos,
                        end: insert_pos,
                        text: ":".to_owned(),
                    },
                    insert_pos,
                    err_state.clone(),
                    10,
                    pos.saturating_sub(insert_pos),
                );
            }

            // --- 3. Newline-broken unquoted key (`first_\n  name: "Alice"`) ---
            if expect == Expect::ObjectColon
                && let Some(prev_cp) = prev
                && prev_cp.kind == TokenKind::UnquotedKey
                && let Some((end_pos, joined)) = scan_broken_unquoted_key(orig_win, prev_cp.token_start)
            {
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: prev_cp.token_start,
                        end: end_pos,
                        text: joined,
                    },
                    prev_cp.token_start,
                    prev_cp.state_before.clone(),
                    9,
                    0,
                );
            }

            // --- 4. Newline-broken bare literal (`+Inf\ninity`, `0xde\ncaf`, `tr\nue`, `0\nxdecaf`) ---
            if matches!(expect, Expect::Value | Expect::ArrayValueOrClose)
                && let Some((end_pos, joined)) = scan_broken_bare_literal(orig_win, pos)
            {
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: pos,
                        end: end_pos,
                        text: joined,
                    },
                    pos,
                    err_state.clone(),
                    9,
                    0,
                );
            }
            if matches!(
                expect,
                Expect::ObjectCommaOrClose | Expect::ArrayCommaOrClose | Expect::Done
            ) && let Some(prev_cp) = prev
                && matches!(prev_cp.kind, TokenKind::Number | TokenKind::Literal)
                && let Some((end_pos, joined)) =
                    scan_broken_bare_literal(orig_win, prev_cp.token_start)
            {
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: prev_cp.token_start,
                        end: end_pos,
                        text: joined,
                    },
                    prev_cp.token_start,
                    prev_cp.state_before.clone(),
                    9,
                    0,
                );
            }

            // --- 5. Backtrack into previous string token (missing closing quote on same line!) ---
            if let Some(prev_cp) = prev
                && let TokenKind::String(delim) = prev_cp.kind
                && prev_cp.token_end > prev_cp.token_start + 1
            {
                let q = delim as char;
                let str_content_end = prev_cp.token_end - 1;
                for split_pos in
                    collect_string_split_positions(orig_win, prev_cp.token_start, str_content_end)
                {
                    // Prefer splitting right BEFORE trailing whitespace or a swallowed delimiter
                    // (e.g. `"x "` -> `"x", `, `"x, {"` -> `"x"}, {`) over leaving it inside the string.
                    let split_cost = if split_pos > prev_cp.token_start + 1
                        && matches!(bytes[split_pos - 1], b' ' | b'\t')
                    {
                        11
                    } else if split_pos < str_content_end
                        && matches!(
                            bytes[split_pos],
                            b' ' | b'\t' | b',' | b':' | b'}' | b']' | b'{' | b'['
                        )
                    {
                        9
                    } else {
                        10
                    };
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: split_pos,
                            end: split_pos,
                            text: q.to_string(),
                        },
                        prev_cp.token_start,
                        prev_cp.state_before.clone(),
                        split_cost,
                        pos.saturating_sub(split_pos),
                    );
                }
            }

            // --- 6. Insert missing opening quote (`"` or `'`) ---
            // 6a. Right at `pos` when expecting a value or object key (e.g. `"mode": rust-heap",`).
            if matches!(
                expect,
                Expect::Value | Expect::ObjectKeyOrClose | Expect::ArrayValueOrClose
            ) && !matches!(b, b'"' | b'\'' | b'}' | b']' | b',' | b':')
            {
                if let Some(q_byte) = find_quote_ahead_on_line(orig_win, pos, 512) {
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: pos,
                            end: pos,
                            text: (q_byte as char).to_string(),
                        },
                        pos,
                        err_state.clone(),
                        10,
                        0,
                    );
                }
            }
            // 6b. Backtrack to `prev.token_start` when `prev` was an unquoted key, number, or literal
            //     whose opening quote was missing (e.g. `pid": 1`, `first-name": 1`, `true"`, `1.2.3"`).
            if let Some(prev_cp) = prev
                && matches!(
                    prev_cp.kind,
                    TokenKind::UnquotedKey | TokenKind::Number | TokenKind::Literal
                )
            {
                let quote_hint = if b == b'"' || b == b'\'' {
                    Some(b)
                } else {
                    find_quote_ahead_on_line(orig_win, pos, 512)
                };
                if let Some(q_byte) = quote_hint {
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: prev_cp.token_start,
                            end: prev_cp.token_start,
                            text: (q_byte as char).to_string(),
                        },
                        prev_cp.token_start,
                        prev_cp.state_before.clone(),
                        10,
                        pos.saturating_sub(prev_cp.token_start),
                    );
                }
            }

            // --- 7. Insert missing closing bracket (`}` or `]`) ---
            if let Some(&top) = err_state.stack.last() {
                let prev_end = prev.map(|c| c.token_end).unwrap_or(pos);
                let prev_line = prev.map(|c| c.line).unwrap_or(0);

                // 7a. Close right after previous token (formatted if multiline).
                if matches!(
                    expect,
                    Expect::ObjectCommaOrClose
                        | Expect::ArrayCommaOrClose
                        | Expect::ObjectKeyOrClose
                        | Expect::ArrayValueOrClose
                ) {
                    let (ins_pos, ins_text) = format_closing_bracket(
                        orig_win,
                        &top,
                        anchor,
                        prev_line,
                        prev_end,
                        newline,
                        false,
                        full_left,
                    );
                    let resume_pos = if ins_pos < pos { prev_end } else { pos };
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: ins_pos,
                            end: ins_pos,
                            text: ins_text,
                        },
                        resume_pos,
                        err_state.clone(),
                        10,
                        pos.saturating_sub(ins_pos),
                    );
                    // Also try inline closer right at `prev_end` if multiline differed.
                    if ins_pos != prev_end {
                        push_candidate(
                            &mut out,
                            orig_win,
                            LocalPatch {
                                start: prev_end,
                                end: prev_end,
                                text: top.kind.close_char().to_string(),
                            },
                            prev_end,
                            err_state.clone(),
                            11,
                            pos.saturating_sub(prev_end),
                        );
                    }
                }

                // 7b. Close BEFORE a preceding comma (e.g. `[{"a": 1, {"b": 2}]` -> `[{"a": 1}, {"b": 2}]`
                //     or `{"filter": [{"id": 1}, "must": []}` -> `{"filter": [{"id": 1}], "must": []}`).
                if let Some(prev_cp) = prev {
                    if prev_cp.kind == TokenKind::Comma {
                        let before_comma = checkpoints
                            .len()
                            .checked_sub(2)
                            .map(|idx| &checkpoints[idx]);
                        let close_anchor_end = before_comma
                            .map(|c| c.token_end)
                            .unwrap_or(prev_cp.token_start);
                        let close_anchor_line = before_comma.map(|c| c.line).unwrap_or(prev_cp.line);
                        let (ins_pos, ins_text) = format_closing_bracket(
                            orig_win,
                            &top,
                            anchor,
                            close_anchor_line,
                            close_anchor_end,
                            newline,
                            false,
                            full_left,
                        );
                        push_candidate(
                            &mut out,
                            orig_win,
                            LocalPatch {
                                start: ins_pos,
                                end: ins_pos,
                                text: ins_text,
                            },
                            close_anchor_end,
                            prev_cp.state_before.clone(),
                            10,
                            pos.saturating_sub(ins_pos),
                        );
                    } else if b == b':'
                        && top.kind == ContainerKind::Array
                        && err_state.stack.iter().any(|f| f.kind == ContainerKind::Object)
                    {
                        // Unclosed array(s) before a sibling object key (`"must": []`)!
                        // Check if `prev_cp` (the key) was preceded by a comma.
                        let prev2 = checkpoints
                            .len()
                            .checked_sub(2)
                            .map(|idx| &checkpoints[idx]);
                        let obj_idx = err_state
                            .stack
                            .iter()
                            .rposition(|f| f.kind == ContainerKind::Object)
                            .unwrap();
                        let inner_frames = &err_state.stack[obj_idx + 1..];

                        if let Some(comma_cp) = prev2.filter(|c| c.kind == TokenKind::Comma) {
                            let prev3 = checkpoints
                                .len()
                                .checked_sub(3)
                                .map(|idx| &checkpoints[idx]);
                            let anchor_end = prev3
                                .map(|c| c.token_end)
                                .unwrap_or(comma_cp.token_start);
                            let anchor_line = prev3.map(|c| c.line).unwrap_or(comma_cp.line);
                            let mut closers = String::new();
                            for f in inner_frames.iter().rev() {
                                if anchor_line > f.open_line {
                                    let indent = if f.indent_start <= f.indent_end
                                        && f.indent_end <= full_left.len()
                                    {
                                        &full_left[f.indent_start..f.indent_end]
                                    } else {
                                        ""
                                    };
                                    closers.push_str(newline);
                                    closers.push_str(indent);
                                }
                                closers.push(f.kind.close_char());
                            }
                            push_candidate(
                                &mut out,
                                orig_win,
                                LocalPatch {
                                    start: anchor_end,
                                    end: anchor_end,
                                    text: closers,
                                },
                                anchor_end,
                                comma_cp.state_before.clone(),
                                9,
                                pos.saturating_sub(anchor_end),
                            );
                        } else {
                            // No comma before sibling key: insert closer(s) + `,` after the token before key.
                            let anchor_end = prev2
                                .map(|c| c.token_end)
                                .unwrap_or(prev_cp.token_start);
                            let anchor_line = prev2.map(|c| c.line).unwrap_or(prev_cp.line);
                            let mut closers = String::new();
                            for f in inner_frames.iter().rev() {
                                if anchor_line > f.open_line {
                                    let indent = if f.indent_start <= f.indent_end
                                        && f.indent_end <= full_left.len()
                                    {
                                        &full_left[f.indent_start..f.indent_end]
                                    } else {
                                        ""
                                    };
                                    closers.push_str(newline);
                                    closers.push_str(indent);
                                }
                                closers.push(f.kind.close_char());
                            }
                            let ins_pos = if closers.starts_with(['\n', '\r']) {
                                multiline_closer_insert_pos(orig_win, anchor_end, false)
                            } else {
                                anchor_end
                            };
                            closers.push(',');
                            push_candidate(
                                &mut out,
                                orig_win,
                                LocalPatch {
                                    start: ins_pos,
                                    end: ins_pos,
                                    text: closers,
                                },
                                anchor_end,
                                prev_cp.state_before.clone(),
                                10,
                                pos.saturating_sub(ins_pos),
                            );
                        }
                    }
                }
            }

            // --- 8. Replace mismatched closer (`}` <-> `]`) ---
            if (b == b'}' || b == b']')
                && let Some(&top) = err_state.stack.last()
                && top.kind.close_byte() != b
            {
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: pos,
                        end: pos + 1,
                        text: top.kind.close_char().to_string(),
                    },
                    pos,
                    err_state.clone(),
                    11,
                    0,
                );
            }

            // --- 9. Delete stray closer (`}` / `]`) or stray `,` / `:` ---
            if matches!(b, b'}' | b']' | b',' | b':') {
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: pos,
                        end: pos + 1,
                        text: String::new(),
                    },
                    pos,
                    err_state.clone(),
                    12,
                    0,
                );
            }

            // --- 10. Insert missing opening bracket (`{` or `[`) ---
            // 10a. Right at `pos` when `expect` is `Value` / `ArrayValueOrClose`
            //      (e.g. `}` -> `{}`, `]` -> `[]`, or `[{"a": 1}, b": 2}]` -> insert `{` before `b`).
            if matches!(expect, Expect::Value | Expect::ArrayValueOrClose) {
                if b == b'}' {
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: pos,
                            end: pos,
                            text: "{".to_owned(),
                        },
                        pos,
                        err_state.clone(),
                        10,
                        0,
                    );
                } else if b == b']' {
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: pos,
                            end: pos,
                            text: "[".to_owned(),
                        },
                        pos,
                        err_state.clone(),
                        10,
                        0,
                    );
                } else {
                    // Could be missing `{` before unquoted key + `:` / `"` or missing `[` before value.
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: pos,
                            end: pos,
                            text: "{".to_owned(),
                        },
                        pos,
                        err_state.clone(),
                        11,
                        0,
                    );
                    push_candidate(
                        &mut out,
                        orig_win,
                        LocalPatch {
                            start: pos,
                            end: pos,
                            text: "[".to_owned(),
                        },
                        pos,
                        err_state.clone(),
                        11,
                        0,
                    );
                }
            }

            // 10b. Backtrack to recent value-start checkpoints (at the same or shallower
            //      container depth — never inside an already-closed inner container!) to
            //      insert missing `{` or `[`.
            //      Covers:
            //      - `[{"a": 1}, "b": 2}]` (insert `{` before `"b"`)
            //      - `{"a": "b": 1}}` (insert `{` before `"b"`)
            //      - `{"items": 1, 2, 3]}` (insert `[` before `1`)
            //      - `{"e": {"k": "v"}, {"k2": "v2"}]}` (insert `[` before `{"k": "v"}`)
            //      - `"a": 1}` (insert `{` before `"a"`)
            //      - `1, 2, 3]` (insert `[` before `1`)
            let err_depth = err_state.stack.len();
            let mut open_tried = 0usize;
            for cp in checkpoints.iter().rev() {
                if open_tried >= 6 {
                    break;
                }
                if cp.state_before.stack.len() > err_depth {
                    continue;
                }
                if matches!(
                    cp.state_before.expect,
                    Expect::Value | Expect::ArrayValueOrClose
                ) {
                    open_tried += 1;
                    // Format multiline opening brace/bracket cleanly if root-level fragment.
                    let is_root = cp.state_before.stack.is_empty();
                    for open_ch in ['{', '['] {
                        let (ins_pos, ins_text) = if is_root
                            && cp.token_start == cp.indent_end
                            && cp.indent_end > cp.line_start
                            && b == (if open_ch == '{' { b'}' } else { b']' })
                            || (is_root
                                && cp.token_start == cp.indent_end
                                && cp.indent_end > cp.line_start
                                && orig_win[cp.token_start..].contains('\n'))
                        {
                            // Multiline root fragment like `  "a": 1,\n  "b": 2\n}` -> `{\n  "a": 1,...`
                            (cp.line_start, format!("{open_ch}{newline}"))
                        } else {
                            (cp.token_start, open_ch.to_string())
                        };
                        let wrap_cost = if (open_ch == '[' && cp.kind == TokenKind::OpenBracket)
                            || (open_ch == '{' && cp.kind == TokenKind::OpenBrace)
                        {
                            14
                        } else {
                            10
                        };
                        push_candidate(
                            &mut out,
                            orig_win,
                            LocalPatch {
                                start: ins_pos,
                                end: ins_pos,
                                text: ins_text,
                            },
                            ins_pos,
                            cp.state_before.clone(),
                            wrap_cost,
                            pos.saturating_sub(cp.token_start),
                        );
                    }
                }
            }

            // --- 11. Missing empty string `""` when both quotes were deleted (`{"a": , "b": 1}`) ---
            if expect == Expect::Value && matches!(b, b',' | b'}' | b']') {
                push_candidate(
                    &mut out,
                    orig_win,
                    LocalPatch {
                        start: pos,
                        end: pos,
                        text: "\"\"".to_owned(),
                    },
                    pos,
                    err_state.clone(),
                    12,
                    0,
                );
            }

            let _ = (err_pos, win_reaches_eof);
            out
        }
    }
}

/// Maps a byte offset in `cand_win` (after applying `p1`) back to `orig_win` coordinates,
/// or returns `None` if it falls strictly inside the newly inserted text of `p1`.
fn map_cand_to_orig(pos_in_cand: usize, p1: &LocalPatch) -> Option<usize> {
    if pos_in_cand <= p1.start {
        Some(pos_in_cand)
    } else if pos_in_cand >= p1.start + p1.text.len() {
        Some(p1.end + (pos_in_cand - (p1.start + p1.text.len())))
    } else {
        None
    }
}

/// Combines a Depth-1 patch `p1` (in `orig_win`) and a Depth-2 patch `p2` (in `cand_win`
/// produced by applying `p1` to `orig_win`) into sorted, non-overlapping patches in `orig_win`.
fn compose_patches(orig_win: &str, p1: &LocalPatch, p2: &LocalPatch) -> Option<Vec<LocalPatch>> {
    let p1_new_end = p1.start + p1.text.len();

    // Case A: p2 is strictly before p1 (or touches p1.start on the left).
    if p2.end <= p1.start {
        if p2.end == p1.start {
            // Merge adjacent patches at `p1.start`.
            let mut merged = p2.text.clone();
            merged.push_str(&p1.text);
            return Some(vec![LocalPatch {
                start: p2.start,
                end: p1.end,
                text: merged,
            }]);
        }
        return Some(vec![p2.clone(), p1.clone()]);
    }

    // Case B: p2 is strictly after p1's new end (or touches p1_new_end on the right).
    if p2.start >= p1_new_end {
        let orig_start = map_cand_to_orig(p2.start, p1)?;
        let orig_end = map_cand_to_orig(p2.end, p1)?;
        if p2.start == p1_new_end {
            // Merge adjacent patches (e.g. insert `"` then insert `,` right after it!).
            let mut merged = p1.text.clone();
            merged.push_str(&p2.text);
            return Some(vec![LocalPatch {
                start: p1.start,
                end: orig_end,
                text: merged,
            }]);
        }
        return Some(vec![
            p1.clone(),
            LocalPatch {
                start: orig_start,
                end: orig_end,
                text: p2.text.clone(),
            },
        ]);
    }

    // Case C: p2 overlaps inside p1's inserted text — merge into one replacement over orig_win.
    let orig_start = if p2.start < p1.start {
        p2.start
    } else {
        p1.start
    };
    let orig_end = if p2.end > p1_new_end {
        map_cand_to_orig(p2.end, p1)?
    } else {
        p1.end
    };
    if orig_start > orig_win.len() || orig_end > orig_win.len() {
        return None;
    }
    let mut merged = String::new();
    if p2.start > p1.start {
        let keep = p2.start - p1.start;
        if !p1.text.is_char_boundary(keep) {
            return None;
        }
        merged.push_str(&p1.text[..keep]);
    }
    merged.push_str(&p2.text);
    if p2.end < p1_new_end {
        let from = p2.end - p1.start;
        if !p1.text.is_char_boundary(from) {
            return None;
        }
        merged.push_str(&p1.text[from..]);
    }
    Some(vec![LocalPatch {
        start: orig_start,
        end: orig_end,
        text: merged,
    }])
}

fn repair_with_backtracking(source: &str) -> String {
    let newline = detect_newline(source);
    let mut rem_delims = count_delimiters_line_safe(source);

    let mut left = String::with_capacity(source.len() + 32);
    let mut right = source;
    let mut state = ParserState::new();
    let mut line_cursor = LineCursor::new(0);
    let mut checkpoints: VecDeque<Checkpoint> = VecDeque::with_capacity(MAX_CHECKPOINTS + 1);

    // Remember the very first token in the document so a huge file missing its root `{` or `[`
    // can still be repaired even after > MAX_CHECKPOINTS tokens.
    let mut first_token_pos: Option<(usize, usize, usize)> = None; // (token_start, line_start, indent_end)
    let mut leading_inserts: Vec<(usize, String)> = Vec::new();

    let mut orig_win = String::with_capacity(LOOKAHEAD_BYTES + 1024);
    let mut cand_win = String::with_capacity(LOOKAHEAD_BYTES + 1024);
    let mut cand_win2 = String::with_capacity(LOOKAHEAD_BYTES + 1024);
    let mut repairs_applied = 0usize;

    loop {
        // Consume leading trivia from `right` directly into `left`.
        let mut rpos = 0usize;
        let trivia_res = skip_trivia(right, &mut rpos);
        if rpos > 0 {
            let trivia = &right[..rpos];
            let base = left.len();
            line_cursor.advance_slice(trivia, base);
            left.push_str(trivia);
            right = &right[rpos..];
        }

        if let Err(err) = trivia_res {
            // Unterminated block comment at EOF.
            if let ParseError::UnterminatedComment { .. } = err {
                left.push_str("*/");
                repairs_applied += 1;
            }
            continue;
        }

        let state_before = state.clone();
        let tok_line = line_cursor.line;
        let tok_line_start = line_cursor.line_start;
        let tok_indent_end = line_cursor.indent_end;

        let mut step_pos = 0usize;
        match step_one_token(
            right,
            &mut step_pos,
            &mut state,
            tok_line,
            tok_line_start,
            tok_indent_end,
        ) {
            StepResult::Done => {
                // Consume any trailing bytes (there shouldn't be any since `step_pos == right.len()`).
                break;
            }
            StepResult::Token { kind, start, end } => {
                debug_assert_eq!(start, 0);
                let tok_str = &right[..end];
                let token_start = left.len();
                line_cursor.advance_slice(tok_str, token_start);
                left.push_str(tok_str);
                right = &right[end..];
                let token_end = left.len();

                match kind {
                    TokenKind::OpenBrace => rem_delims.sub_byte(b'{'),
                    TokenKind::CloseBrace => rem_delims.sub_byte(b'}'),
                    TokenKind::OpenBracket => rem_delims.sub_byte(b'['),
                    TokenKind::CloseBracket => rem_delims.sub_byte(b']'),
                    _ => {}
                }

                if first_token_pos.is_none() {
                    first_token_pos = Some((token_start, tok_line_start, tok_indent_end));
                }

                // Track where the current member's value started on the enclosing frame so
                // a missing `[` or `{` before a very large first element can always be restored.
                if matches!(
                    state_before.expect,
                    Expect::Value | Expect::ArrayValueOrClose
                ) {
                    let parent_idx = if matches!(kind, TokenKind::OpenBrace | TokenKind::OpenBracket)
                    {
                        state.stack.len().checked_sub(2)
                    } else {
                        state.stack.len().checked_sub(1)
                    };
                    if let Some(idx) = parent_idx {
                        state.stack[idx].value_start =
                            Some((token_start, tok_line_start, tok_indent_end));
                    }
                } else if kind == TokenKind::Comma
                    && let Some(top) = state.stack.last_mut()
                {
                    // Keep `value_start` on Object if we're in an Object whose value may have been
                    // a missing-`[` array like `"pps": { ... }, { ... }]`! Clear only on `:` or `{`.
                    if top.kind == ContainerKind::Array {
                        top.value_start = None;
                    }
                } else if kind == TokenKind::Colon
                    && let Some(top) = state.stack.last_mut()
                {
                    top.value_start = None;
                }

                if checkpoints.len() == MAX_CHECKPOINTS {
                    checkpoints.pop_front();
                }
                checkpoints.push_back(Checkpoint {
                    token_start,
                    token_end,
                    state_before,
                    kind,
                    line: tok_line,
                    line_start: tok_line_start,
                    indent_end: tok_indent_end,
                });
            }
            StepResult::Error(raw_err) => {
                if repairs_applied >= MAX_REPAIRS_PER_DOC {
                    left.push_str(right);
                    break;
                }

                // Special fast handling for root-level missing `{` or `[` when `first_token`
                // has already scrolled out of the checkpoint ring buffer.
                if let ParseError::UnexpectedToken {
                    pos: 0,
                    expect: Expect::Done,
                } = raw_err
                    && state.stack.is_empty()
                    && let Some((ft_start, ft_line_start, ft_indent_end)) = first_token_pos
                    && checkpoints
                        .front()
                        .is_none_or(|front| front.token_start > ft_start)
                {
                    let b = right.as_bytes()[0];
                    let first_byte = left.as_bytes().get(ft_start).copied();
                    // Never prepend `{` in front of an existing `{` (`{{` is always invalid JSON5!).
                    let allow = match b {
                        b',' | b']' => true,
                        b':' | b'}' => first_byte != Some(b'{') && first_byte != Some(b'['),
                        _ => false,
                    };
                    if allow {
                        let open_kind = if matches!(b, b',' | b']') {
                            ContainerKind::Array
                        } else {
                            ContainerKind::Object
                        };
                        let open_ch = if open_kind == ContainerKind::Array {
                            '['
                        } else {
                            '{'
                        };
                        let (ins_pos, ins_text) =
                            if ft_start == ft_indent_end && ft_indent_end > ft_line_start {
                                (ft_line_start, format!("{open_ch}{newline}"))
                            } else {
                                (ft_start, open_ch.to_string())
                            };
                        leading_inserts.push((ins_pos, ins_text));
                        checkpoints.clear();
                        state.push_container(OpenFrame {
                            kind: open_kind,
                            open_line: 0,
                            indent_start: ft_line_start,
                            indent_end: ft_indent_end,
                            value_start: None,
                        });
                        state.expect = match open_kind {
                            ContainerKind::Array => Expect::ArrayCommaOrClose,
                            ContainerKind::Object => {
                                if b == b':' {
                                    Expect::ObjectColon
                                } else {
                                    Expect::ObjectCommaOrClose
                                }
                            }
                        };
                        repairs_applied += 1;
                        continue;
                    }
                }

                // Special fast handling for a missing `[` before a large first value inside an
                // Object (e.g. `"pps": { ... 100 tokens ... }, { ... }]` or `"pps": { ... 100 tokens ... }]}`)
                // when that value's start has already scrolled out of the checkpoint ring buffer!
                if let ParseError::UnexpectedToken { pos: 0, expect } = raw_err
                    && matches!(expect, Expect::ObjectKeyOrClose | Expect::ObjectCommaOrClose)
                    && let Some(&top) = state.stack.last()
                    && top.kind == ContainerKind::Object
                    && let Some((vs_start, vs_line_start, vs_indent_end)) = top.value_start
                    && checkpoints
                        .front()
                        .is_none_or(|front| front.token_start > vs_start)
                    && rem_delims.close_square > state.stack_square + rem_delims.open_square
                {
                    let b = right.as_bytes()[0];
                    let valid_trigger = if expect == Expect::ObjectCommaOrClose {
                        b == b']'
                    } else {
                        matches!(
                            b,
                            b'{' | b'[' | b'"' | b'\'' | b'0'..=b'9' | b'-' | b'+' | b'.' | b't' | b'f' | b'n' | b'I' | b'N'
                        )
                    };
                    if valid_trigger {
                        leading_inserts.push((vs_start, "[".to_owned()));
                        state.push_container(OpenFrame {
                            kind: ContainerKind::Array,
                            open_line: 0,
                            indent_start: vs_line_start,
                            indent_end: vs_indent_end,
                            value_start: None,
                        });
                        state.expect = if expect == Expect::ObjectCommaOrClose {
                            Expect::ArrayCommaOrClose
                        } else {
                            Expect::ArrayValueOrClose
                        };
                        repairs_applied += 1;
                        continue;
                    }
                }

                // Build the local backtracking + lookahead window `[anchor .. left.len() + right_take]`.
                let anchor = checkpoints
                    .front()
                    .map(|c| c.line_start.min(c.token_start))
                    .unwrap_or(left.len());
                let right_take = take_window_bytes(right, LOOKAHEAD_BYTES);
                let win_reaches_eof = right_take == right.len();

                orig_win.clear();
                orig_win.push_str(&left[anchor..]);
                let err_pos_in_win = orig_win.len();
                orig_win.push_str(&right[..right_take]);

                // Translate `raw_err` from `right`-relative offsets into `orig_win` coordinates.
                let win_err = match raw_err {
                    ParseError::UnterminatedString {
                        quote_start,
                        delim,
                        break_pos,
                        hit_eof,
                        trailing_backslash,
                    } => ParseError::UnterminatedString {
                        quote_start: err_pos_in_win + quote_start,
                        delim,
                        break_pos: err_pos_in_win + break_pos,
                        hit_eof: hit_eof && win_reaches_eof,
                        trailing_backslash,
                    },
                    ParseError::UnterminatedComment { comment_start } => {
                        ParseError::UnterminatedComment {
                            comment_start: err_pos_in_win + comment_start,
                        }
                    }
                    ParseError::UnexpectedToken { pos, expect } => ParseError::UnexpectedToken {
                        pos: err_pos_in_win + pos,
                        expect,
                    },
                    ParseError::UnexpectedEof { pos, expect } => ParseError::UnexpectedEof {
                        pos: err_pos_in_win + pos,
                        expect,
                    },
                };

                // Translate checkpoints into `orig_win` coordinates.
                let win_checkpoints: Vec<Checkpoint> = checkpoints
                    .iter()
                    .map(|cp| Checkpoint {
                        token_start: cp.token_start - anchor,
                        token_end: cp.token_end - anchor,
                        state_before: cp.state_before.clone(),
                        kind: cp.kind,
                        line: cp.line,
                        line_start: cp.line_start.saturating_sub(anchor),
                        indent_end: cp.indent_end.saturating_sub(anchor),
                    })
                    .collect();

                let d1_candidates = generate_candidates(
                    &orig_win,
                    &win_err,
                    err_pos_in_win,
                    &state,
                    &win_checkpoints,
                    newline,
                    anchor,
                    &left,
                    win_reaches_eof,
                );

                // Evaluate Depth-1 candidates.
                let mut best: Option<(Candidate, CandidateScore)> = None;
                let mut beam: Vec<(Candidate, SimOutcome)> = Vec::new();

                for cand in d1_candidates {
                    let outcome = simulate_candidate(
                        &orig_win,
                        win_reaches_eof,
                        err_pos_in_win,
                        &cand,
                        rem_delims,
                        &mut cand_win,
                        true,
                    );
                    if best
                        .as_ref()
                        .is_none_or(|(_, best_score)| outcome.score > *best_score)
                    {
                        best = Some((cand.clone(), outcome.score));
                    }
                    if !outcome.score.clean_window && outcome.hit_error.is_some() {
                        beam.push((cand, outcome));
                    }
                }

                // If no Depth-1 candidate achieved a clean window (or clean EOF with 0 imbalance),
                // expand the top Depth-1 candidates by one more repair step (Depth-2 search)
                // to handle adjacent 2-char deletions (`",`, `":`, `,"`, `:"`, `},`, `],`, `,{`,
                // `,[`, `:{`, `:[`, `{"`, `["`, `"}`, `"]`, `[{`, `}]`, etc.)!
                let need_depth2 = match &best {
                    None => true,
                    Some((_, sc)) => {
                        !sc.clean_window || (win_reaches_eof && !sc.clean_eof) || sc.neg_imbalance < 0
                    }
                };
                if need_depth2 && !beam.is_empty() {
                    beam.sort_by(|a, b| b.1.score.cmp(&a.1.score));
                    beam.truncate(DEPTH2_MAX_BEAM);

                    for (cand1, outcome1) in beam {
                        if cand1.patches.len() != 1 {
                            continue;
                        }
                        let Some((err2, err2_pos, state2, cps2)) = outcome1.hit_error else {
                            continue;
                        };
                        // Only chain Depth-2 if the 2nd error is closely coupled to the 1st repair
                        // (not an unrelated error many tokens later in a multi-error document).
                        if cps2.len() > 8 || err2_pos > err_pos_in_win + 128 {
                            continue;
                        }
                        apply_patches_to_buf(&orig_win, &cand1.patches, &mut cand_win);
                        let p1 = &cand1.patches[0];

                        // Combine checkpoints from before p1 + newly parsed `cps2`.
                        let mut combined_cps: Vec<Checkpoint> = win_checkpoints
                            .iter()
                            .filter(|cp| cp.token_end <= cand1.resume_from_pos)
                            .cloned()
                            .collect();
                        combined_cps.extend(cps2);

                        let d2_candidates = generate_candidates(
                            &cand_win,
                            &err2,
                            err2_pos,
                            &state2,
                            &combined_cps,
                            newline,
                            anchor,
                            &left,
                            win_reaches_eof,
                        );

                        for cand2 in d2_candidates {
                            if cand2.patches.len() != 1 {
                                continue;
                            }
                            let Some(composed_patches) =
                                compose_patches(&orig_win, p1, &cand2.patches[0])
                            else {
                                continue;
                            };
                            let resume2_orig = map_cand_to_orig(cand2.resume_from_pos, p1)
                                .unwrap_or(cand1.resume_from_pos);
                            let (resume_from_pos, resume_state) =
                                if resume2_orig < cand1.resume_from_pos {
                                    (resume2_orig, cand2.resume_state.clone())
                                } else {
                                    (cand1.resume_from_pos, cand1.resume_state.clone())
                                };
                            let composed = Candidate {
                                patches: composed_patches,
                                resume_from_pos,
                                resume_state,
                                cost: cand1.cost + cand2.cost,
                                distance: cand1.distance + cand2.distance,
                                delim_delta: add_delim_deltas(cand1.delim_delta, cand2.delim_delta),
                            };
                            let outcome2 = simulate_candidate(
                                &orig_win,
                                win_reaches_eof,
                                err_pos_in_win,
                                &composed,
                                rem_delims,
                                &mut cand_win2,
                                false,
                            );
                            if best
                                .as_ref()
                                .is_none_or(|(_, best_score)| outcome2.score > *best_score)
                            {
                                best = Some((composed, outcome2.score));
                            }
                        }
                    }
                }

                // Apply the winning candidate (if it actually makes progress)!
                if let Some((winner, score)) = best
                    && (score.clean_eof
                        || score.clean_window
                        || score.orig_pos_reached > err_pos_in_win)
                {
                    let min_patch_start = winner
                        .patches
                        .iter()
                        .map(|p| p.start)
                        .min()
                        .unwrap_or(err_pos_in_win);
                    let max_patch_end = winner
                        .patches
                        .iter()
                        .map(|p| p.end)
                        .max()
                        .unwrap_or(err_pos_in_win);
                    let rollback_local = winner.resume_from_pos.min(min_patch_start);
                    let rollback_abs = anchor + rollback_local;

                    // Restore remaining delimiter counts for rolled-back tokens in `left[rollback_abs..]`.
                    if rollback_abs < left.len() {
                        let rolled_counts = count_delimiters_line_safe(&left[rollback_abs..]);
                        rem_delims.open_curly += rolled_counts.open_curly;
                        rem_delims.close_curly += rolled_counts.close_curly;
                        rem_delims.open_square += rolled_counts.open_square;
                        rem_delims.close_square += rolled_counts.close_square;
                    }
                    // Apply winner's delimiter delta.
                    let d = winner.delim_delta;
                    rem_delims.open_curly = rem_delims.open_curly.saturating_add_signed(d.0);
                    rem_delims.close_curly = rem_delims.close_curly.saturating_add_signed(d.1);
                    rem_delims.open_square = rem_delims.open_square.saturating_add_signed(d.2);
                    rem_delims.close_square = rem_delims.close_square.saturating_add_signed(d.3);

                    // Build patched slice covering `rollback_local..max_patch_end.max(err_pos_in_win)`.
                    let splice_end = max_patch_end.max(err_pos_in_win);
                    let right_consumed = splice_end.saturating_sub(err_pos_in_win);

                    let mut patched_segment = String::new();
                    let mut cur = rollback_local;
                    for patch in &winner.patches {
                        if patch.start > cur {
                            patched_segment.push_str(&orig_win[cur..patch.start]);
                        }
                        patched_segment.push_str(&patch.text);
                        cur = patch.end;
                    }
                    if cur < splice_end {
                        patched_segment.push_str(&orig_win[cur..splice_end]);
                    }

                    // Roll back `left`, `checkpoints`, `state`, and `line_cursor` to `rollback_abs`.
                    while checkpoints
                        .back()
                        .is_some_and(|cp| cp.token_end > rollback_abs)
                    {
                        checkpoints.pop_back();
                    }
                    // Restore `line_cursor` from the last surviving checkpoint or recompute on the small tail.
                    if let Some(last_cp) = checkpoints.back() {
                        line_cursor = LineCursor {
                            line: last_cp.line,
                            line_start: last_cp.line_start,
                            indent_end: last_cp.indent_end,
                            at_indent: false,
                        };
                        let between = &left[last_cp.token_start..rollback_abs];
                        line_cursor.advance_slice(between, last_cp.token_start);
                    } else {
                        line_cursor = LineCursor::new(0);
                        // Recompute line info from the start of the line containing `rollback_abs`.
                        let ls = left[..rollback_abs]
                            .rfind('\n')
                            .map(|i| i + 1)
                            .unwrap_or(0);
                        line_cursor.line = left[..ls].bytes().filter(|&b| b == b'\n').count();
                        line_cursor.line_start = ls;
                        line_cursor.indent_end = ls;
                        line_cursor.at_indent = true;
                        line_cursor.advance_slice(&left[ls..rollback_abs], ls);
                    }

                    left.truncate(rollback_abs);
                    right = &right[right_consumed..];
                    state = winner.resume_state;

                    // Re-parse `patched_segment` cleanly into `left` (updating `state`, `checkpoints`, `rem_delims`).
                    let mut seg_pos = 0usize;
                    let mut seg_failed = false;
                    while seg_pos < patched_segment.len() {
                        let trivia_start = seg_pos;
                        if skip_trivia(&patched_segment, &mut seg_pos).is_err() {
                            seg_failed = true;
                            break;
                        }
                        if seg_pos > trivia_start {
                            let triv = &patched_segment[trivia_start..seg_pos];
                            let base = left.len();
                            line_cursor.advance_slice(triv, base);
                            left.push_str(triv);
                        }
                        if seg_pos >= patched_segment.len() {
                            break;
                        }

                        // If a token might straddle the boundary between `patched_segment` and `right`
                        // (e.g. we just inserted an opening `"` at the end of `patched_segment` whose
                        // content + closing `"` live in `right`!), stop here and handle it via a
                        // small combined prefix if needed.
                        let st_before = state.clone();
                        let tl = line_cursor.line;
                        let tls = line_cursor.line_start;
                        let tie = line_cursor.indent_end;
                        let mut try_pos = seg_pos;
                        match step_one_token(&patched_segment, &mut try_pos, &mut state, tl, tls, tie)
                        {
                            StepResult::Token { kind, start, end }
                                if end < patched_segment.len()
                                    || right.is_empty()
                                    || matches!(
                                        kind,
                                        TokenKind::OpenBrace
                                            | TokenKind::CloseBrace
                                            | TokenKind::OpenBracket
                                            | TokenKind::CloseBracket
                                            | TokenKind::Colon
                                            | TokenKind::Comma
                                            | TokenKind::String(_)
                                    ) =>
                            {
                                let tok_str = &patched_segment[start..end];
                                let ts = left.len();
                                line_cursor.advance_slice(tok_str, ts);
                                left.push_str(tok_str);
                                let te = left.len();
                                match kind {
                                    TokenKind::OpenBrace => rem_delims.sub_byte(b'{'),
                                    TokenKind::CloseBrace => rem_delims.sub_byte(b'}'),
                                    TokenKind::OpenBracket => rem_delims.sub_byte(b'['),
                                    TokenKind::CloseBracket => rem_delims.sub_byte(b']'),
                                    _ => {}
                                }
                                if first_token_pos.is_none() {
                                    first_token_pos = Some((ts, tls, tie));
                                }
                                if checkpoints.len() == MAX_CHECKPOINTS {
                                    checkpoints.pop_front();
                                }
                                checkpoints.push_back(Checkpoint {
                                    token_start: ts,
                                    token_end: te,
                                    state_before: st_before,
                                    kind,
                                    line: tl,
                                    line_start: tls,
                                    indent_end: tie,
                                });
                                seg_pos = end;
                            }
                            _ => {
                                // Straddling token (e.g. newly inserted opening `"` before text in `right`)!
                                // Restore `state` and parse this single straddling token across `patched_segment[seg_pos..] + right`.
                                let bridge_before = st_before.clone();
                                state = st_before;
                                let rem_seg = &patched_segment[seg_pos..];
                                let r_take = take_window_bytes(right, 4096);
                                let mut bridge = String::with_capacity(rem_seg.len() + r_take);
                                bridge.push_str(rem_seg);
                                bridge.push_str(&right[..r_take]);
                                let mut bp = 0usize;
                                if let StepResult::Token { kind, start, end } =
                                    step_one_token(&bridge, &mut bp, &mut state, tl, tls, tie)
                                {
                                    let tok_str = &bridge[start..end];
                                    let ts = left.len();
                                    line_cursor.advance_slice(tok_str, ts);
                                    left.push_str(tok_str);
                                    let te = left.len();
                                    match kind {
                                        TokenKind::OpenBrace => rem_delims.sub_byte(b'{'),
                                        TokenKind::CloseBrace => rem_delims.sub_byte(b'}'),
                                        TokenKind::OpenBracket => rem_delims.sub_byte(b'['),
                                        TokenKind::CloseBracket => rem_delims.sub_byte(b']'),
                                        _ => {}
                                    }
                                    if first_token_pos.is_none() {
                                        first_token_pos = Some((ts, tls, tie));
                                    }
                                    if checkpoints.len() == MAX_CHECKPOINTS {
                                        checkpoints.pop_front();
                                    }
                                    checkpoints.push_back(Checkpoint {
                                        token_start: ts,
                                        token_end: te,
                                        state_before: bridge_before,
                                        kind,
                                        line: tl,
                                        line_start: tls,
                                        indent_end: tie,
                                    });
                                    if end >= rem_seg.len() {
                                        right = &right[end - rem_seg.len()..];
                                        seg_pos = patched_segment.len();
                                    } else {
                                        seg_pos += end;
                                    }
                                } else {
                                    // Could not advance straddling token; copy remainder and move on.
                                    left.push_str(rem_seg);
                                    seg_failed = true;
                                    break;
                                }
                            }
                        }
                    }

                    let _ = seg_failed;
                    repairs_applied += 1;
                    continue;
                }

                // Fallback: no candidate made progress — copy 1 char from `right` to guarantee termination.
                if let Some(ch) = right.chars().next() {
                    let clen = ch.len_utf8();
                    let base = left.len();
                    line_cursor.advance_slice(&right[..clen], base);
                    left.push_str(&right[..clen]);
                    right = &right[clen..];
                    repairs_applied += 1;
                } else {
                    break;
                }
            }
        }
    }

    if leading_inserts.is_empty() {
        left
    } else {
        leading_inserts.sort_by_key(|(offset, _)| *offset);
        let extra: usize = leading_inserts.iter().map(|(_, t)| t.len()).sum();
        let mut final_out = String::with_capacity(left.len() + extra);
        let mut cursor = 0usize;
        for (offset, text) in leading_inserts {
            if offset > cursor {
                final_out.push_str(&left[cursor..offset]);
                cursor = offset;
            }
            final_out.push_str(&text);
        }
        if cursor < left.len() {
            final_out.push_str(&left[cursor..]);
        }
        final_out
    }
}

#[cfg(test)]
mod tests {
    use super::repair;

    fn is_tree_sitter_valid(source: &str) -> bool {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_json5_orchard::LANGUAGE.into())
            .expect("json5 grammar");
        let Some(tree) = parser.parse(source, None) else {
            return false;
        };
        !tree.root_node().has_error()
    }

    fn assert_repairs(broken: &str, expected: &str) {
        let actual = repair(broken);
        assert_eq!(actual, expected, "repair failed for:\n{broken}");
        assert_eq!(
            repair(&actual),
            actual,
            "repair should be idempotent for:\n{actual}"
        );
    }

    fn assert_repairs_valid(broken: &str) -> String {
        let actual = repair(broken);
        assert!(
            is_tree_sitter_valid(&actual),
            "repaired output is NOT valid JSON5!\n--- broken ---\n{broken}\n--- repaired ---\n{actual}"
        );
        assert_eq!(
            repair(&actual),
            actual,
            "repair should be idempotent for:\n{actual}"
        );
        actual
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
        // Does not merge value on previous line with next unquoted key — inserts missing comma instead.
        assert_repairs("{\n  a: true\n  b: 2\n}", "{\n  a: true,\n  b: 2\n}");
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
            "[tr\nue, fal\nse, nu\nll, 0\nxdecaf, 1e\n+10, 1e+\n10]",
            "[true, false, null, 0xdecaf, 1e+10, 1e+10]",
        );
        assert_repairs("+Inf\ninity", "+Infinity");
        assert_repairs("tr\nue", "true");

        // Does not merge across object keys, invalid numbers, or adjacent literals — inserts comma instead.
        assert_repairs("{\n  a: 12\n  e3: 4\n}", "{\n  a: 12,\n  e3: 4\n}");
        assert_repairs("[0\n5]", "[0,\n5]");
        assert_repairs("[true\nfalse]", "[true,\nfalse]");
        assert_repairs("[+Infinity\nNaN]", "[+Infinity,\nNaN]");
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

    #[test]
    fn repairs_missing_quotes_commas_colons_and_adjacent_pairs() {
        // Missing closing quote on value (multiline and single-line).
        assert_repairs(
            "{\n  \"cmd\": \"target\\\\release\\\\app.exe,\n  \"pid\": 34212\n}",
            "{\n  \"cmd\": \"target\\\\release\\\\app.exe\",\n  \"pid\": 34212\n}",
        );
        assert_repairs(
            r#"{"cmd":"target.exe,"pid":34212}"#,
            r#"{"cmd":"target.exe","pid":34212}"#,
        );
        assert_repairs(
            r#"{"a": "foo, "b": 2}"#,
            r#"{"a": "foo", "b": 2}"#,
        );
        assert_repairs(
            r#"{"a": "foo}"#,
            r#"{"a": "foo"}"#,
        );
        // Missing opening quote on value and key.
        assert_repairs(
            r#"{"mode": rust-heap", "pid": 1}"#,
            r#"{"mode": "rust-heap", "pid": 1}"#,
        );
        assert_repairs(
            r#"{"a": 1, pid": 34212}"#,
            r#"{"a": 1, "pid": 34212}"#,
        );
        assert_repairs(
            r#"{"a": 1, first-name": "Ana"}"#,
            r#"{"a": 1, "first-name": "Ana"}"#,
        );
        assert_repairs(
            r#"{"flag": true", "n": 1}"#,
            r#"{"flag": "true", "n": 1}"#,
        );
        // Missing closing quote on key.
        assert_repairs(
            r#"{"cmd: "target.exe"}"#,
            r#"{"cmd": "target.exe"}"#,
        );
        // Missing comma and missing colon.
        assert_repairs(r#"{"a": 1 "b": 2}"#, r#"{"a": 1, "b": 2}"#);
        assert_repairs(r#"[1 2 3]"#, r#"[1, 2, 3]"#);
        assert_repairs(r#"{"a" 1, "b" "two"}"#, r#"{"a": 1, "b": "two"}"#);

        // Adjacent 2-character deletions:
        // quote + comma
        assert_repairs(
            "{\n  \"cmd\": \"target.exe\n  \"pid\": 34212\n}",
            "{\n  \"cmd\": \"target.exe\",\n  \"pid\": 34212\n}",
        );
        assert_repairs(r#"{"a": "x "b": 2}"#, r#"{"a": "x", "b": 2}"#);
        // quote + colon
        assert_repairs(r#"{"a "x"}"#, r#"{"a": "x"}"#);
        assert_repairs(r#"{"a 1, "b": 2}"#, r#"{"a": 1, "b": 2}"#);
        // colon + quote
        assert_repairs(r#"{"a" x", "b": 2}"#, r#"{"a": "x", "b": 2}"#);
        // comma + quote
        assert_repairs(r#"{"a": 1 b": 2}"#, r#"{"a": 1, "b": 2}"#);
        assert_repairs(r#"["a" b"]"#, r#"["a", "b"]"#);
        // brace/bracket + comma
        assert_repairs(r#"[{"a": 1 {"b": 2}]"#, r#"[{"a": 1}, {"b": 2}]"#);
        assert_repairs(r#"{"a": [1, 2 "b": 3}"#, r#"{"a": [1, 2], "b": 3}"#);
        // comma + brace/bracket
        assert_repairs(r#"[{"a": 1} "b": 2}]"#, r#"[{"a": 1}, {"b": 2}]"#);
        assert_repairs_valid(r#"[[1] 2]]"#);
        assert_repairs(r#"[[1, 2] 3, 4]]"#, r#"[[1, 2], [3, 4]]"#);
        // colon + brace/bracket
        assert_repairs(r#"{"a" "b": 1}}"#, r#"{"a": {"b": 1}}"#);
        assert_repairs(r#"{"a" 1, 2]}"#, r#"{"a": [1, 2]}"#);
        // brace/bracket + quote
        assert_repairs(r#"a": 1}"#, r#"{"a": 1}"#);
        assert_repairs(r#"[{"a": 1}, b": 2}]"#, r#"[{"a": 1}, {"b": 2}]"#);
        assert_repairs(r#"{"a": x", "y"]}"#, r#"{"a": ["x", "y"]}"#);
        // quote + brace/bracket
        assert_repairs(r#"[{"a": "x, {"b": 2}]"#, r#"[{"a": "x"}, {"b": 2}]"#);
        assert_repairs(r#"{"a": ["x, "b": 2}"#, r#"{"a": ["x"], "b": 2}"#);
        // two brackets
        assert_repairs(r#"{"a": "b": 1}]}"#, r#"{"a": [{"b": 1}]}"#);
        // empty string (both quotes deleted)
        assert_repairs(r#"{"a": , "b": 1}"#, r#"{"a": "", "b": 1}"#);
        // empty string (one quote deleted)
        assert_repairs(
            "{\n  \"empty\": \",\n  \"next\": 1\n}",
            "{\n  \"empty\": \"\",\n  \"next\": 1\n}",
        );
    }

    #[test]
    fn repairs_test2_missing_quote_exactly_and_fast() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../test2.json");
        if !path.exists() {
            return;
        }
        let original = std::fs::read_to_string(&path).expect("read test2.json");
        let broken = original.replacen(".exe\",", ".exe,", 1);
        assert_ne!(broken, original);

        let start = std::time::Instant::now();
        let repaired = repair(&broken);
        let elapsed = start.elapsed();

        assert_eq!(
            repaired, original,
            "test2.json missing quote should restore the exact original file!"
        );
        assert!(
            elapsed.as_millis() < 2000,
            "repair took too long: {elapsed:?}"
        );
    }

    #[test]
    fn exhaustive_single_and_adjacent_double_special_char_deletions() {
        let fixtures = [
            "{\n  \"dhatFileVersion\": 2,\n  \"mode\": \"rust-heap\",\n  \"verb\": \"Allocated\",\n  \"bklt\": true,\n  \"bkacc\": false,\n  \"tu\": \"µs\",\n  \"cmd\": \"target\\\\release\\\\api_rust_url_shortener.exe\",\n  \"pid\": 34212,\n  \"pps\": [\n    {\n      \"tb\": 32,\n      \"mb\": 16,\n      \"fs\": [\n        1,\n        2,\n        3\n      ]\n    },\n    {\n      \"tb\": 16,\n      \"tags\": [\"alpha\", \"beta\", \"gamma\"],\n      \"meta\": {\"nested\": \"ok\", \"empty\": \"\"}\n    }\n  ]\n}\n",
            r#"{"a":1,"b":"hello","c":[1,2,3],"d":{"x":"foo","y":true,"z":null},"e":[{"k":"v"},{"k2":"v2"}]}"#,
            "{\n  // JSON5 sample\n  unquotedKey: 'single-quoted',\n  numbers: [0xdecaf, +Infinity, NaN, .5],\n  nested: {\n    enabled: true,\n    \"quoted-key\": \"value\",\n  },\n}\n",
        ];

        let is_special = |b: u8| matches!(b, b'"' | b'\'' | b',' | b':' | b'{' | b'}' | b'[' | b']');

        let mut single_total = 0usize;
        let mut single_failed = Vec::new();
        let mut double_total = 0usize;
        let mut double_failed = Vec::new();

        for (fi, src) in fixtures.iter().enumerate() {
            let bytes = src.as_bytes();
            let specials: Vec<usize> = (0..bytes.len())
                .filter(|&i| {
                    if !is_special(bytes[i]) {
                        return false;
                    }
                    // Skip specials inside comments.
                    if let Some(ls) = src[..i].rfind('\n') {
                        if src[ls..i].contains("//") {
                            return false;
                        }
                    } else if src[..i].contains("//") {
                        return false;
                    }
                    true
                })
                .collect();

            // 1. Every single special-char deletion
            for &idx in &specials {
                single_total += 1;
                let mut broken = String::with_capacity(src.len() - 1);
                broken.push_str(&src[..idx]);
                broken.push_str(&src[idx + 1..]);
                let repaired = repair(&broken);
                if !is_tree_sitter_valid(&repaired) {
                    let ch = bytes[idx] as char;
                    single_failed.push(format!(
                        "fixture[{fi}] single delete '{ch}' at {idx}:\n--- broken ---\n{broken}\n--- repaired ---\n{repaired}"
                    ));
                }
            }

            // 2. Every adjacent pair of special chars (separated only by whitespace!)
            for pair in specials.windows(2) {
                let (i1, i2) = (pair[0], pair[1]);
                if !src[i1 + 1..i2].chars().all(char::is_whitespace) {
                    continue;
                }
                double_total += 1;
                let mut broken = String::with_capacity(src.len() - 2);
                broken.push_str(&src[..i1]);
                broken.push_str(&src[i1 + 1..i2]);
                broken.push_str(&src[i2 + 1..]);
                let repaired = repair(&broken);
                if !is_tree_sitter_valid(&repaired) {
                    let c1 = bytes[i1] as char;
                    let c2 = bytes[i2] as char;
                    double_failed.push(format!(
                        "fixture[{fi}] double delete '{c1}'+'{c2}' at {i1},{i2}:\n--- broken ---\n{broken}\n--- repaired ---\n{repaired}"
                    ));
                }
            }
        }

        eprintln!(
            "Single deletions: {}/{} passed; Adjacent double deletions: {}/{} passed",
            single_total - single_failed.len(),
            single_total,
            double_total - double_failed.len(),
            double_total
        );
        for f in single_failed.iter().take(10) {
            eprintln!("SINGLE FAIL:\n{f}\n");
        }
        for f in double_failed.iter().take(10) {
            eprintln!("DOUBLE FAIL:\n{f}\n");
        }
        assert!(
            single_failed.is_empty(),
            "{} / {} single deletions failed",
            single_failed.len(),
            single_total
        );
        assert!(
            double_failed.is_empty(),
            "{} / {} adjacent double deletions failed",
            double_failed.len(),
            double_total
        );
    }

    #[test]
    fn randomized_multi_deletion_and_test2_fuzz() {
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let is_special = |b: u8| matches!(b, b'"' | b'\'' | b',' | b':' | b'{' | b'}' | b'[' | b']');

        // 1. Multi-error (3 to 5 simultaneous random special-char deletions) on a realistic doc.
        let sample = "{\n  \"dhatFileVersion\": 2,\n  \"mode\": \"rust-heap\",\n  \"verb\": \"Allocated\",\n  \"bklt\": true,\n  \"bkacc\": false,\n  \"tu\": \"µs\",\n  \"cmd\": \"target\\\\release\\\\api_rust_url_shortener.exe\",\n  \"pid\": 34212,\n  \"pps\": [\n    {\n      \"tb\": 32,\n      \"mb\": 16,\n      \"fs\": [1, 2, 3, 4, 5]\n    },\n    {\n      \"tb\": 16,\n      \"tags\": [\"alpha\", \"beta\", \"gamma\"],\n      \"meta\": {\"nested\": \"ok\", \"empty\": \"\"}\n    },\n    {\n      \"tb\": 464,\n      \"eb\": 464,\n      \"fs\": [10, 20, 30]\n    }\n  ]\n}\n";
        let sample_specials: Vec<usize> = sample
            .as_bytes()
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| is_special(b).then_some(i))
            .collect();

        let mut multi_failed = Vec::new();
        for trial in 0..50usize {
            let count = 3 + (next_u64() as usize % 3);
            let mut chosen: Vec<usize> = Vec::new();
            let mut attempts = 0;
            while chosen.len() < count && attempts < 100 {
                attempts += 1;
                let idx = sample_specials[next_u64() as usize % sample_specials.len()];
                // Keep separate error sites at least 8 bytes apart so they don't collapse into
                // an unrecoverable 3+ char deletion cluster.
                if chosen.iter().all(|&c| c.abs_diff(idx) >= 8) {
                    chosen.push(idx);
                }
            }
            chosen.sort_unstable();
            let mut broken = String::with_capacity(sample.len());
            let mut prev = 0;
            for &idx in &chosen {
                broken.push_str(&sample[prev..idx]);
                prev = idx + 1;
            }
            broken.push_str(&sample[prev..]);
            let repaired = repair(&broken);
            if !is_tree_sitter_valid(&repaired) {
                multi_failed.push(format!(
                    "trial {trial} deleted {:?}:\n--- broken ---\n{broken}\n--- repaired ---\n{repaired}",
                    chosen
                        .iter()
                        .map(|&i| (i, sample.as_bytes()[i] as char))
                        .collect::<Vec<_>>()
                ));
            }
        }
        eprintln!(
            "Multi-error (3-5 deletions): {}/50 passed",
            50 - multi_failed.len()
        );
        for f in multi_failed.iter().take(5) {
            eprintln!("MULTI FAIL:\n{f}\n");
        }
        assert!(
            multi_failed.is_empty(),
            "{} / 50 multi-error trials failed",
            multi_failed.len()
        );

        // 2. Random single and adjacent double deletions on the real 1.3 MB test2.json (when present).
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../test2.json");
        if !path.exists() {
            return;
        }
        let test2 = std::fs::read_to_string(&path).expect("read test2.json");
        let t2_bytes = test2.as_bytes();
        // Sample first 128 KB slice + end of file (so Tree-sitter verification stays fast in debug mode).
        // Also test 10 full 1.3 MB mutations directly!
        let specials: Vec<usize> = (0..t2_bytes.len())
            .filter(|&i| is_special(t2_bytes[i]))
            .collect();
        let adjacent_pairs: Vec<(usize, usize)> = specials
            .windows(2)
            .filter(|w| test2[w[0] + 1..w[1]].chars().all(char::is_whitespace))
            .map(|w| (w[0], w[1]))
            .collect();

        let mut t2_single_fail = Vec::new();
        for trial in 0..10usize {
            let idx = specials[next_u64() as usize % specials.len()];
            let mut broken = String::with_capacity(test2.len() - 1);
            broken.push_str(&test2[..idx]);
            broken.push_str(&test2[idx + 1..]);
            let repaired = repair(&broken);
            if !super::is_valid_json5(&repaired) {
                t2_single_fail.push(format!(
                    "test2 single trial {trial} '{}' at {idx}",
                    t2_bytes[idx] as char
                ));
            }
        }

        let mut t2_double_fail = Vec::new();
        for trial in 0..10usize {
            let (i1, i2) = adjacent_pairs[next_u64() as usize % adjacent_pairs.len()];
            let mut broken = String::with_capacity(test2.len() - 2);
            broken.push_str(&test2[..i1]);
            broken.push_str(&test2[i1 + 1..i2]);
            broken.push_str(&test2[i2 + 1..]);
            let repaired = repair(&broken);
            if !super::is_valid_json5(&repaired) {
                t2_double_fail.push(format!(
                    "test2 double trial {trial} '{}'+'{}' at {i1},{i2}",
                    t2_bytes[i1] as char, t2_bytes[i2] as char
                ));
            }
        }

        eprintln!(
            "test2.json (1.3 MB): single {}/10 passed, adjacent double {}/10 passed",
            10 - t2_single_fail.len(),
            10 - t2_double_fail.len()
        );
        assert!(t2_single_fail.is_empty(), "{t2_single_fail:?}");
        assert!(t2_double_fail.is_empty(), "{t2_double_fail:?}");
    }
}
