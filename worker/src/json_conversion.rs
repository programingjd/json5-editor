//! Strict JSON output from JSON5 source, using a fast single-pass converter
//! with Tree-sitter fallback for rare Unicode identifier/whitespace edge cases.
use std::fmt::Write as _;

use tree_sitter::{Node, Tree};

const NEWLINE_SPACES: &str = "\n                                                                                                                                ";
const SPACES: &str = "                                                                                                                                ";

#[inline]
fn push_newline_indent(output: &mut String, depth: usize) {
    let mut spaces = depth.saturating_mul(2);
    if spaces <= SPACES.len() {
        output.push_str(&NEWLINE_SPACES[..1 + spaces]);
        return;
    }
    output.push_str(NEWLINE_SPACES);
    spaces -= SPACES.len();
    while spaces >= SPACES.len() {
        output.push_str(SPACES);
        spaces -= SPACES.len();
    }
    if spaces > 0 {
        output.push_str(&SPACES[..spaces]);
    }
}

fn estimate_pretty_capacity(source: &str) -> usize {
    let bytes = source.as_bytes();
    let sample_len = bytes.len().min(4096);
    if sample_len >= 64 {
        let mut newlines = 0usize;
        for &b in &bytes[..sample_len] {
            if b == b'\n' {
                newlines += 1;
            }
        }
        if newlines.saturating_mul(16) < sample_len {
            return source
                .len()
                .saturating_add((source.len() / 5).saturating_mul(3))
                .saturating_add(64);
        }
    }
    source
        .len()
        .saturating_add(source.len() / 8)
        .saturating_add(64)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Object,
    Array,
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
fn is_ascii_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

#[inline]
fn is_ascii_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

#[inline]
fn next_expect_after_value(stack: &[Container]) -> Expect {
    match stack.last() {
        Some(Container::Object) => Expect::ObjectCommaOrClose,
        Some(Container::Array) => Expect::ArrayCommaOrClose,
        None => Expect::Done,
    }
}

/// Zero-allocation RFC 8259 strict JSON validator (matches JS `JSON.parse`).
pub(super) fn is_strict_json(source: &str) -> bool {
    is_strict_json_impl::<true>(source)
}

/// Like [`is_strict_json`], but also returns `false` if any string contains `\/`
/// (which `convert` unescapes to `/`).
pub(super) fn is_strict_json_canonical_escapes(source: &str) -> bool {
    is_strict_json_impl::<false>(source)
}

fn is_strict_json_impl<const ALLOW_ESCAPED_SLASH: bool>(source: &str) -> bool {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut stack = Vec::<Container>::with_capacity(64);
    let mut expect = Expect::Value;

    loop {
        while pos < len && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        if expect == Expect::Done {
            return pos == len && stack.is_empty();
        }
        if pos >= len {
            return false;
        }
        let b = bytes[pos];
        match expect {
            Expect::ObjectKeyOrClose => {
                if b == b'}' {
                    if stack.pop() != Some(Container::Object) {
                        return false;
                    }
                    pos += 1;
                    expect = next_expect_after_value(&stack);
                } else if b == b'"' {
                    if !scan_strict_json_string::<ALLOW_ESCAPED_SLASH>(bytes, &mut pos) {
                        return false;
                    }
                    if pos < len && bytes[pos] == b':' {
                        pos += 1;
                        expect = Expect::Value;
                    } else {
                        expect = Expect::ObjectColon;
                    }
                } else {
                    return false;
                }
            }
            Expect::ObjectColon => {
                if b != b':' {
                    return false;
                }
                pos += 1;
                expect = Expect::Value;
            }
            Expect::ObjectCommaOrClose => {
                if b == b',' {
                    pos += 1;
                    while pos < len && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
                        pos += 1;
                    }
                    // Strict JSON forbids trailing commas.
                    if pos >= len || bytes[pos] != b'"' {
                        return false;
                    }
                    expect = Expect::ObjectKeyOrClose;
                } else if b == b'}' {
                    if stack.pop() != Some(Container::Object) {
                        return false;
                    }
                    pos += 1;
                    expect = next_expect_after_value(&stack);
                } else {
                    return false;
                }
            }
            Expect::ArrayValueOrClose => {
                if b == b']' {
                    if stack.pop() != Some(Container::Array) {
                        return false;
                    }
                    pos += 1;
                    expect = next_expect_after_value(&stack);
                } else {
                    expect = Expect::Value;
                }
            }
            Expect::ArrayCommaOrClose => {
                if b == b',' {
                    pos += 1;
                    while pos < len && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
                        pos += 1;
                    }
                    // Strict JSON forbids trailing commas.
                    if pos >= len || bytes[pos] == b']' {
                        return false;
                    }
                    expect = Expect::Value;
                } else if b == b']' {
                    if stack.pop() != Some(Container::Array) {
                        return false;
                    }
                    pos += 1;
                    expect = next_expect_after_value(&stack);
                } else {
                    return false;
                }
            }
            Expect::Value => match b {
                b'{' => {
                    stack.push(Container::Object);
                    pos += 1;
                    expect = Expect::ObjectKeyOrClose;
                }
                b'[' => {
                    stack.push(Container::Array);
                    pos += 1;
                    expect = Expect::ArrayValueOrClose;
                }
                b'"' => {
                    if !scan_strict_json_string::<ALLOW_ESCAPED_SLASH>(bytes, &mut pos) {
                        return false;
                    }
                    expect = next_expect_after_value(&stack);
                }
                b't' => {
                    if !bytes[pos..].starts_with(b"true") {
                        return false;
                    }
                    pos += 4;
                    expect = next_expect_after_value(&stack);
                }
                b'f' => {
                    if !bytes[pos..].starts_with(b"false") {
                        return false;
                    }
                    pos += 5;
                    expect = next_expect_after_value(&stack);
                }
                b'n' => {
                    if !bytes[pos..].starts_with(b"null") {
                        return false;
                    }
                    pos += 4;
                    expect = next_expect_after_value(&stack);
                }
                b'-' | b'0'..=b'9' => {
                    if !scan_strict_json_number(bytes, &mut pos) {
                        return false;
                    }
                    expect = next_expect_after_value(&stack);
                }
                _ => return false,
            },
            Expect::Done => unreachable!(),
        }
    }
}

#[inline]
fn scan_strict_json_string<const ALLOW_ESCAPED_SLASH: bool>(
    bytes: &[u8],
    pos: &mut usize,
) -> bool {
    let len = bytes.len();
    let mut i = *pos + 1;
    while i < len {
        let b = bytes[i];
        if b == b'"' {
            *pos = i + 1;
            return true;
        }
        if b == b'\\' {
            i += 1;
            if i >= len {
                return false;
            }
            match bytes[i] {
                b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => {
                    i += 1;
                }
                b'/' if ALLOW_ESCAPED_SLASH => {
                    i += 1;
                }
                b'u' => {
                    if i + 5 > len
                        || !bytes[i + 1].is_ascii_hexdigit()
                        || !bytes[i + 2].is_ascii_hexdigit()
                        || !bytes[i + 3].is_ascii_hexdigit()
                        || !bytes[i + 4].is_ascii_hexdigit()
                    {
                        return false;
                    }
                    i += 5;
                }
                _ => return false,
            }
            continue;
        }
        if b < 0x20 {
            return false;
        }
        i += 1;
    }
    false
}

#[inline]
fn scan_strict_json_number(bytes: &[u8], pos: &mut usize) -> bool {
    let len = bytes.len();
    let mut i = *pos;
    if bytes[i] == b'-' {
        i += 1;
        if i >= len {
            return false;
        }
    }
    match bytes[i] {
        b'0' => {
            i += 1;
            if i < len && bytes[i].is_ascii_digit() {
                return false;
            }
        }
        b'1'..=b'9' => {
            i += 1;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        _ => return false,
    }
    if i < len && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if i < len && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < len && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    *pos = i;
    true
}

/// Fast single-pass JSON5-to-strict-JSON converter.
///
/// Returns `Some(Ok(json))` or `Some(Err(message))` directly for all standard ASCII/UTF-8
/// JSON5 documents. Returns `None` only on rare non-ASCII identifier or non-ASCII
/// whitespace edge cases so the caller can fall back to Tree-sitter.
pub(super) fn try_convert_fast(source: &str, compact: bool) -> Option<Result<String, String>> {
    if crate::parser::is_blank(source) {
        return Some(Ok(String::new()));
    }
    if compact {
        convert_fast_impl::<true>(source)
    } else {
        convert_fast_impl::<false>(source)
    }
}

#[inline]
fn scan_json5_string_fast(bytes: &[u8], pos: &mut usize) -> StringScan {
    let len = bytes.len();
    let start = *pos;
    let delim = bytes[start];
    let mut i = start + 1;
    let mut needs_rewrite = delim != b'"';
    while i < len {
        let b = bytes[i];
        if b == delim {
            *pos = i + 1;
            return if needs_rewrite {
                StringScan::Rewrite
            } else {
                StringScan::Verbatim
            };
        }
        if b == b'\\' {
            i += 1;
            if i >= len {
                return StringScan::SyntaxError;
            }
            match bytes[i] {
                b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => {
                    i += 1;
                }
                b'u' => {
                    if i + 5 > len
                        || !bytes[i + 1].is_ascii_hexdigit()
                        || !bytes[i + 2].is_ascii_hexdigit()
                        || !bytes[i + 3].is_ascii_hexdigit()
                        || !bytes[i + 4].is_ascii_hexdigit()
                    {
                        return StringScan::SyntaxError;
                    }
                    i += 5;
                }
                b'\'' | b'/' | b'v' => {
                    needs_rewrite = true;
                    i += 1;
                }
                b'0' => return StringScan::Fallback,
                b'x' => {
                    if i + 3 > len
                        || !bytes[i + 1].is_ascii_hexdigit()
                        || !bytes[i + 2].is_ascii_hexdigit()
                    {
                        return StringScan::SyntaxError;
                    }
                    needs_rewrite = true;
                    i += 3;
                }
                b'\n' => {
                    needs_rewrite = true;
                    i += 1;
                }
                b'\r' => {
                    if i + 1 < len && bytes[i + 1] == b'\n' {
                        needs_rewrite = true;
                        i += 2;
                    } else {
                        return StringScan::Fallback;
                    }
                }
                _ => return StringScan::Fallback,
            }
            continue;
        }
        if b < 0x20 {
            return StringScan::Fallback;
        }
        i += 1;
    }
    StringScan::SyntaxError
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringScan {
    Verbatim,
    Rewrite,
    SyntaxError,
    Fallback,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TriviaOutcome {
    Ok { skipped: bool },
    SyntaxError,
    Fallback,
}

#[inline]
fn skip_json5_trivia(bytes: &[u8], pos: &mut usize) -> TriviaOutcome {
    let len = bytes.len();
    let start = *pos;
    while *pos < len {
        let b = bytes[*pos];
        match b {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c => {
                *pos += 1;
            }
            0xEF if bytes.get(*pos + 1) == Some(&0xBB) && bytes.get(*pos + 2) == Some(&0xBF) => {
                *pos += 3;
            }
            b'/' => match bytes.get(*pos + 1) {
                Some(b'/') => {
                    *pos += 2;
                    while *pos < len {
                        let cb = bytes[*pos];
                        if cb == b'\n' || cb == b'\r' {
                            break;
                        }
                        if cb == 0xE2
                            && bytes.get(*pos + 1) == Some(&0x80)
                            && matches!(bytes.get(*pos + 2), Some(0xA8 | 0xA9))
                        {
                            *pos += 3;
                            break;
                        }
                        *pos += 1;
                    }
                }
                Some(b'*') => {
                    *pos += 2;
                    let mut closed = false;
                    while *pos < len {
                        if bytes[*pos] == b'*' && bytes.get(*pos + 1) == Some(&b'/') {
                            *pos += 2;
                            closed = true;
                            break;
                        }
                        *pos += 1;
                    }
                    if !closed {
                        return TriviaOutcome::SyntaxError;
                    }
                }
                _ => break,
            },
            b if b >= 0x80 => return TriviaOutcome::Fallback,
            _ => break,
        }
    }
    TriviaOutcome::Ok {
        skipped: *pos != start,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumberScan {
    Verbatim,
    Rewrite,
    SyntaxError,
}

#[inline]
fn scan_json5_number(bytes: &[u8], pos: &mut usize) -> NumberScan {
    let len = bytes.len();
    let start = *pos;
    let mut i = start;
    let mut rewrite = false;
    if bytes[i] == b'+' {
        rewrite = true;
        i += 1;
        if i >= len {
            return NumberScan::SyntaxError;
        }
    } else if bytes[i] == b'-' {
        i += 1;
        if i >= len {
            return NumberScan::SyntaxError;
        }
    }
    let nb = bytes[i];
    if nb == b'I' {
        if !bytes[i..].starts_with(b"Infinity") {
            return NumberScan::SyntaxError;
        }
        i += 8;
        rewrite = true;
    } else if nb == b'N' {
        if !bytes[i..].starts_with(b"NaN") {
            return NumberScan::SyntaxError;
        }
        i += 3;
        rewrite = true;
    } else if nb == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X')) {
        i += 2;
        let hex_start = i;
        while i < len && bytes[i].is_ascii_hexdigit() {
            i += 1;
        }
        if i == hex_start {
            return NumberScan::SyntaxError;
        }
        rewrite = true;
    } else if nb == b'.' {
        rewrite = true;
        i += 1;
        let frac_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return NumberScan::SyntaxError;
        }
        if i < len && matches!(bytes[i], b'e' | b'E') {
            i += 1;
            if i < len && matches!(bytes[i], b'+' | b'-') {
                i += 1;
            }
            let exp_start = i;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp_start {
                return NumberScan::SyntaxError;
            }
        }
    } else if nb.is_ascii_digit() {
        if nb == b'0' {
            i += 1;
            if i < len && bytes[i].is_ascii_digit() {
                return NumberScan::SyntaxError;
            }
        } else {
            i += 1;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < len && bytes[i] == b'.' {
            i += 1;
            let frac_start = i;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == frac_start {
                // Trailing decimal point (e.g. `1.` or `1.e5`) needs stripping in strict JSON.
                rewrite = true;
            }
        }
        if i < len && matches!(bytes[i], b'e' | b'E') {
            i += 1;
            if i < len && matches!(bytes[i], b'+' | b'-') {
                i += 1;
            }
            let exp_start = i;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == exp_start {
                return NumberScan::SyntaxError;
            }
        }
    } else {
        return NumberScan::SyntaxError;
    }
    if bytes
        .get(i)
        .is_some_and(|&next| is_ascii_ident_continue(next) || next == b'.' || next >= 0x80)
    {
        return NumberScan::SyntaxError;
    }
    *pos = i;
    if rewrite {
        NumberScan::Rewrite
    } else {
        NumberScan::Verbatim
    }
}

fn convert_fast_impl<const COMPACT: bool>(source: &str) -> Option<Result<String, String>> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut output = String::with_capacity(if COMPACT {
        len
    } else {
        estimate_pretty_capacity(source)
    });
    let mut stack = Vec::<Container>::with_capacity(64);
    let mut expect = Expect::Value;
    let mut pos = 0usize;
    let mut pending_comma = false;
    let mut container_empty = false;
    // In COMPACT mode, batch contiguous verbatim strict-JSON runs into one `push_str` memcpy.
    let mut run_start: Option<usize> = None;
    let mut run_end = 0usize;

    macro_rules! flush_run {
        () => {
            if COMPACT {
                if let Some(rs) = run_start.take() {
                    if run_end > rs {
                        output.push_str(&source[rs..run_end]);
                    }
                }
            }
        };
    }

    macro_rules! emit_verbatim {
        ($start:expr, $end:expr) => {{
            let s = $start;
            let e = $end;
            if COMPACT {
                if let Some(_) = run_start {
                    if run_end == s {
                        run_end = e;
                    } else {
                        flush_run!();
                        run_start = Some(s);
                        run_end = e;
                    }
                } else {
                    run_start = Some(s);
                    run_end = e;
                }
            } else {
                output.push_str(&source[s..e]);
            }
        }};
    }

    macro_rules! emit_char {
        ($at:expr, $ch:expr) => {{
            if COMPACT {
                let s = $at;
                if let Some(_) = run_start {
                    if run_end == s {
                        run_end = s + 1;
                    } else {
                        flush_run!();
                        run_start = Some(s);
                        run_end = s + 1;
                    }
                } else {
                    run_start = Some(s);
                    run_end = s + 1;
                }
            } else {
                output.push($ch);
            }
        }};
    }

    let syntax_err = || Some(Err("Cannot convert invalid JSON5 syntax".into()));

    loop {
        match skip_json5_trivia(bytes, &mut pos) {
            TriviaOutcome::Ok { .. } => {}
            TriviaOutcome::SyntaxError => return syntax_err(),
            TriviaOutcome::Fallback => return None,
        }
        if expect == Expect::Done {
            if pos != len {
                return syntax_err();
            }
            break;
        }
        if pos >= len {
            return syntax_err();
        }

        let b = bytes[pos];
        match expect {
            Expect::ObjectKeyOrClose => {
                if b == b'}' {
                    if stack.pop() != Some(Container::Object) {
                        return syntax_err();
                    }
                    pending_comma = false;
                    if !COMPACT && !container_empty {
                        push_newline_indent(&mut output, stack.len());
                    }
                    emit_char!(pos, '}');
                    pos += 1;
                    container_empty = false;
                    expect = next_expect_after_value(&stack);
                } else {
                    if pending_comma {
                        if COMPACT {
                            flush_run!();
                            output.push(',');
                        } else {
                            output.push(',');
                            push_newline_indent(&mut output, stack.len());
                        }
                        pending_comma = false;
                    } else if !COMPACT && container_empty {
                        push_newline_indent(&mut output, stack.len());
                    }
                    container_empty = false;

                    if b == b'"' || b == b'\'' {
                        let start = pos;
                        match scan_json5_string_fast(bytes, &mut pos) {
                            StringScan::Verbatim => {
                                // Mega fast path for `"key":` in JSON/JSON5!
                                if pos < len && bytes[pos] == b':' {
                                    pos += 1;
                                    if COMPACT {
                                        emit_verbatim!(start, pos);
                                    } else {
                                        output.push_str(&source[start..pos]);
                                        output.push(' ');
                                    }
                                    expect = Expect::Value;
                                } else {
                                    emit_verbatim!(start, pos);
                                    expect = Expect::ObjectColon;
                                }
                            }
                            StringScan::Rewrite => {
                                flush_run!();
                                if let Err(err) =
                                    write_string_fast(&source[start..pos], true, &mut output)
                                {
                                    return Some(Err(err));
                                }
                                if pos < len && bytes[pos] == b':' {
                                    pos += 1;
                                    output.push_str(if COMPACT { ":" } else { ": " });
                                    expect = Expect::Value;
                                } else {
                                    expect = Expect::ObjectColon;
                                }
                            }
                            StringScan::SyntaxError => return syntax_err(),
                            StringScan::Fallback => return None,
                        }
                    } else if is_ascii_ident_start(b) {
                        let start = pos;
                        pos += 1;
                        while pos < len && is_ascii_ident_continue(bytes[pos]) {
                            pos += 1;
                        }
                        if pos < len && (bytes[pos] == b'\\' || bytes[pos] >= 0x80) {
                            return None;
                        }
                        let ident = &source[start..pos];
                        if matches!(ident, "true" | "false" | "null") {
                            return None;
                        }
                        flush_run!();
                        output.push('"');
                        output.push_str(ident);
                        output.push('"');
                        if pos < len && bytes[pos] == b':' {
                            pos += 1;
                            output.push_str(if COMPACT { ":" } else { ": " });
                            expect = Expect::Value;
                        } else {
                            expect = Expect::ObjectColon;
                        }
                    } else if b >= 0x80 || b == b'\\' {
                        return None;
                    } else {
                        return syntax_err();
                    }
                }
            }
            Expect::ObjectColon => {
                if b != b':' {
                    return syntax_err();
                }
                if COMPACT {
                    emit_char!(pos, ':');
                } else {
                    output.push_str(": ");
                }
                pos += 1;
                expect = Expect::Value;
            }
            Expect::ObjectCommaOrClose => {
                if b == b',' {
                    let comma_pos = pos;
                    pos += 1;
                    // In COMPACT mode, keep the verbatim run unbroken across `,` when the next
                    // byte immediately begins a double-quoted key!
                    if COMPACT && pos < len && bytes[pos] == b'"' {
                        emit_char!(comma_pos, ',');
                        pending_comma = false;
                    } else {
                        pending_comma = true;
                    }
                    expect = Expect::ObjectKeyOrClose;
                } else if b == b'}' {
                    if stack.pop() != Some(Container::Object) {
                        return syntax_err();
                    }
                    if !COMPACT {
                        push_newline_indent(&mut output, stack.len());
                    }
                    emit_char!(pos, '}');
                    pos += 1;
                    container_empty = false;
                    expect = next_expect_after_value(&stack);
                } else {
                    return syntax_err();
                }
            }
            Expect::ArrayValueOrClose => {
                if b == b']' {
                    if stack.pop() != Some(Container::Array) {
                        return syntax_err();
                    }
                    pending_comma = false;
                    if !COMPACT && !container_empty {
                        push_newline_indent(&mut output, stack.len());
                    }
                    emit_char!(pos, ']');
                    pos += 1;
                    container_empty = false;
                    expect = next_expect_after_value(&stack);
                } else {
                    if pending_comma {
                        if COMPACT {
                            flush_run!();
                            output.push(',');
                        } else {
                            output.push(',');
                            push_newline_indent(&mut output, stack.len());
                        }
                        pending_comma = false;
                    } else if !COMPACT && container_empty {
                        push_newline_indent(&mut output, stack.len());
                    }
                    container_empty = false;
                    expect = Expect::Value;
                }
            }
            Expect::ArrayCommaOrClose => {
                if b == b',' {
                    let comma_pos = pos;
                    pos += 1;
                    // In COMPACT mode, keep the verbatim run unbroken across `,` when the next
                    // byte immediately begins a strict JSON value (not `]`, trivia, or comment)!
                    if COMPACT
                        && pos < len
                        && matches!(
                            bytes[pos],
                            b'"' | b'{' | b'[' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n'
                        )
                    {
                        emit_char!(comma_pos, ',');
                        pending_comma = false;
                    } else {
                        pending_comma = true;
                    }
                    expect = Expect::ArrayValueOrClose;
                } else if b == b']' {
                    if stack.pop() != Some(Container::Array) {
                        return syntax_err();
                    }
                    if !COMPACT {
                        push_newline_indent(&mut output, stack.len());
                    }
                    emit_char!(pos, ']');
                    pos += 1;
                    container_empty = false;
                    expect = next_expect_after_value(&stack);
                } else {
                    return syntax_err();
                }
            }
            Expect::Value => match b {
                b'{' => {
                    emit_char!(pos, '{');
                    stack.push(Container::Object);
                    container_empty = true;
                    pos += 1;
                    expect = Expect::ObjectKeyOrClose;
                }
                b'[' => {
                    emit_char!(pos, '[');
                    stack.push(Container::Array);
                    container_empty = true;
                    pos += 1;
                    expect = Expect::ArrayValueOrClose;
                }
                b'"' | b'\'' => {
                    let start = pos;
                    match scan_json5_string_fast(bytes, &mut pos) {
                        StringScan::Verbatim => {
                            emit_verbatim!(start, pos);
                        }
                        StringScan::Rewrite => {
                            flush_run!();
                            if let Err(err) =
                                write_string_fast(&source[start..pos], true, &mut output)
                            {
                                return Some(Err(err));
                            }
                        }
                        StringScan::SyntaxError => return syntax_err(),
                        StringScan::Fallback => return None,
                    }
                    expect = next_expect_after_value(&stack);
                }
                b't' => {
                    if !bytes[pos..].starts_with(b"true") {
                        return syntax_err();
                    }
                    let end = pos + 4;
                    if bytes
                        .get(end)
                        .is_some_and(|&next| is_ascii_ident_continue(next) || next >= 0x80)
                    {
                        return syntax_err();
                    }
                    emit_verbatim!(pos, end);
                    pos = end;
                    expect = next_expect_after_value(&stack);
                }
                b'f' => {
                    if !bytes[pos..].starts_with(b"false") {
                        return syntax_err();
                    }
                    let end = pos + 5;
                    if bytes
                        .get(end)
                        .is_some_and(|&next| is_ascii_ident_continue(next) || next >= 0x80)
                    {
                        return syntax_err();
                    }
                    emit_verbatim!(pos, end);
                    pos = end;
                    expect = next_expect_after_value(&stack);
                }
                b'n' => {
                    if !bytes[pos..].starts_with(b"null") {
                        return syntax_err();
                    }
                    let end = pos + 4;
                    if bytes
                        .get(end)
                        .is_some_and(|&next| is_ascii_ident_continue(next) || next >= 0x80)
                    {
                        return syntax_err();
                    }
                    emit_verbatim!(pos, end);
                    pos = end;
                    expect = next_expect_after_value(&stack);
                }
                b'+' | b'-' | b'0'..=b'9' | b'.' | b'I' | b'N' => {
                    let start = pos;
                    match scan_json5_number(bytes, &mut pos) {
                        NumberScan::Verbatim => {
                            emit_verbatim!(start, pos);
                        }
                        NumberScan::Rewrite => {
                            flush_run!();
                            if let Err(err) = write_number(&source[start..pos], &mut output) {
                                return Some(Err(err));
                            }
                        }
                        NumberScan::SyntaxError => return syntax_err(),
                    }
                    expect = next_expect_after_value(&stack);
                }
                _ => return syntax_err(),
            },
            Expect::Done => unreachable!(),
        }
    }

    flush_run!();
    if !stack.is_empty() {
        return syntax_err();
    }
    if output.is_empty() {
        return Some(Err("Cannot convert an empty JSON5 document".into()));
    }
    Some(Ok(output))
}

/// Tree-sitter fallback converter for rare non-ASCII identifier/whitespace JSON5 inputs.
pub(super) fn convert(tree: &Tree, source: &str, compact: bool) -> Result<String, String> {
    if crate::parser::is_blank(source) {
        return Ok(String::new());
    }
    let root = tree.root_node();
    if root.has_error() {
        return Err("Cannot convert invalid JSON5 syntax".into());
    }
    let mut output = String::with_capacity(if compact {
        source.len()
    } else {
        estimate_pretty_capacity(source)
    });
    let mut cursor = tree.walk();
    let mut depth = 0usize;
    let mut previous = None;

    // Walk iteratively so deeply nested input does not recurse on the WASM stack.
    'visit: loop {
        let node = cursor.node();
        match node.kind() {
            "file" | "object" | "array" | "member" => {
                if cursor.goto_first_child() {
                    continue;
                }
            }
            "comment" => {}
            kind => {
                if kind == "," && is_trailing_comma(node) {
                    // JSON5 permits a comma immediately before a container closes.
                } else {
                    if !compact && matches!(previous, Some('{' | '[')) && !matches!(kind, "}" | "]")
                    {
                        push_newline_indent(&mut output, depth);
                    }
                    match kind {
                        "{" | "[" => {
                            output.push(kind.as_bytes()[0] as char);
                            depth += 1;
                        }
                        "}" | "]" => {
                            depth = depth.saturating_sub(1);
                            if !compact && !matches!(previous, Some('{' | '[')) {
                                push_newline_indent(&mut output, depth);
                            }
                            output.push(kind.as_bytes()[0] as char);
                        }
                        "," => {
                            output.push(',');
                            if !compact {
                                push_newline_indent(&mut output, depth);
                            }
                        }
                        ":" => output.push_str(if compact { ":" } else { ": " }),
                        "true" | "false" | "null" => output.push_str(kind),
                        "string" | "identifier" => {
                            write_string_fast(
                                node.utf8_text(source.as_bytes())
                                    .map_err(|error| error.to_string())?,
                                kind == "string",
                                &mut output,
                            )?;
                        }
                        "number" => {
                            write_number(
                                node.utf8_text(source.as_bytes())
                                    .map_err(|error| error.to_string())?,
                                &mut output,
                            )?;
                        }
                        _ => return Err(format!("Cannot convert JSON5 node `{kind}`")),
                    }
                    previous = Some(if kind.len() == 1 {
                        kind.as_bytes()[0] as char
                    } else {
                        'v'
                    });
                }
            }
        }
        if cursor.goto_next_sibling() {
            continue;
        }
        loop {
            if !cursor.goto_parent() {
                break 'visit;
            }
            if cursor.goto_next_sibling() {
                continue 'visit;
            }
        }
    }
    if output.is_empty() {
        return Err("Cannot convert an empty JSON5 document".into());
    }
    Ok(output)
}

fn is_trailing_comma(node: Node<'_>) -> bool {
    let mut next = node.next_sibling();
    while let Some(node) = next {
        if node.kind() != "comment" {
            return matches!(node.kind(), "}" | "]");
        }
        next = node.next_sibling();
    }
    false
}

/// Zero-allocation JSON5 string/identifier writer directly into `output`.
fn write_string_fast(token: &str, quoted: bool, output: &mut String) -> Result<(), String> {
    let content = if quoted {
        let delimiter = token
            .as_bytes()
            .first()
            .copied()
            .ok_or("Missing string delimiter")?;
        if !matches!(delimiter, b'\'' | b'"')
            || token.len() < 2
            || token.as_bytes().last() != Some(&delimiter)
        {
            return Err("Unterminated JSON5 string".into());
        }
        &token[1..token.len() - 1]
    } else {
        token
    };

    output.push('"');
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut seg_start = 0usize;
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == b'\\' {
            if i > seg_start {
                output.push_str(&content[seg_start..i]);
            }
            i += 1;
            if i >= len {
                return Err("Incomplete JSON5 escape".into());
            }
            let escaped_byte = bytes[i];
            if !quoted && escaped_byte != b'u' {
                return Err("Invalid JSON5 identifier escape".into());
            }
            match escaped_byte {
                b'u' | b'x' => {
                    let count = if escaped_byte == b'x' { 2 } else { 4 };
                    i += 1;
                    if i + count > len
                        || !bytes[i..i + count].iter().all(u8::is_ascii_hexdigit)
                    {
                        return Err("Invalid JSON5 hexadecimal escape".into());
                    }
                    output.push_str(if escaped_byte == b'x' { "\\u00" } else { "\\u" });
                    output.push_str(&content[i..i + count]);
                    i += count;
                }
                b'\'' | b'/' => {
                    output.push(escaped_byte as char);
                    i += 1;
                }
                b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => {
                    output.push('\\');
                    output.push(escaped_byte as char);
                    i += 1;
                }
                b'v' => {
                    output.push_str("\\u000b");
                    i += 1;
                }
                b'0' if !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                    output.push_str("\\u0000");
                    i += 1;
                }
                b'0'..=b'9' => return Err("Invalid JSON5 numeric escape".into()),
                b'\n' => {
                    i += 1;
                }
                b'\r' => {
                    i += 1;
                    if i < len && bytes[i] == b'\n' {
                        i += 1;
                    }
                }
                0xE2 if bytes.get(i + 1) == Some(&0x80)
                    && matches!(bytes.get(i + 2), Some(0xA8 | 0xA9)) =>
                {
                    i += 3;
                }
                _ => {
                    let ch = content[i..].chars().next().expect("valid utf8");
                    write_character(ch, output);
                    i += ch.len_utf8();
                }
            }
            seg_start = i;
        } else if b == b'"' || b < 0x20 {
            if i > seg_start {
                output.push_str(&content[seg_start..i]);
            }
            write_character(b as char, output);
            i += 1;
            seg_start = i;
        } else {
            i += 1;
        }
    }
    if seg_start < len {
        output.push_str(&content[seg_start..len]);
    }
    output.push('"');
    Ok(())
}

fn write_character(character: char, output: &mut String) {
    match character {
        '"' => output.push_str("\\\""),
        '\\' => output.push_str("\\\\"),
        '\n' => output.push_str("\\n"),
        '\r' => output.push_str("\\r"),
        '\t' => output.push_str("\\t"),
        '\u{8}' => output.push_str("\\b"),
        '\u{c}' => output.push_str("\\f"),
        character if character < ' ' => {
            let _ = write!(output, "\\u{:04x}", character as u32);
        }
        character => output.push(character),
    }
}

fn write_number(token: &str, output: &mut String) -> Result<(), String> {
    let unsigned = token.strip_prefix(['+', '-']).unwrap_or(token);
    if matches!(unsigned, "Infinity" | "NaN") {
        output.push_str("null");
        return Ok(());
    }
    if let Some(hex) = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        // Base 10^9 limbs preserve integer digits without passing through f64.
        let mut decimal = vec![0u32];
        for character in hex.chars() {
            let mut carry = character
                .to_digit(16)
                .ok_or("Invalid JSON5 hexadecimal number")? as u64;
            for limb in &mut decimal {
                let value = *limb as u64 * 16 + carry;
                *limb = (value % 1_000_000_000) as u32;
                carry = value / 1_000_000_000;
            }
            if carry > 0 {
                decimal.push(carry as u32);
            }
        }
        if token.starts_with('-') {
            output.push('-');
        }
        let _ = write!(output, "{}", decimal.last().unwrap());
        for limb in decimal[..decimal.len() - 1].iter().rev() {
            let _ = write!(output, "{limb:09}");
        }
    } else {
        if token.starts_with('-') {
            output.push('-');
        }
        let exponent = unsigned.find(['e', 'E']).unwrap_or(unsigned.len());
        let mantissa = &unsigned[..exponent];
        if mantissa.starts_with('.') {
            output.push('0');
        }
        output.push_str(mantissa.strip_suffix('.').unwrap_or(mantissa));
        output.push_str(&unsigned[exponent..]);
    }
    Ok(())
}
