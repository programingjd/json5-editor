use std::fmt::Write as _;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::{
    client::{BodyFormat, HttpMethod},
    query::url_with_default_scheme,
};

const FORM_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'*')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b' ');

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CurlShell {
    Bash,
    Cmd,
}

pub(super) enum CurlBody<'a> {
    None,
    Json { text: &'a str, convert_json5: bool },
    Text(&'a str),
    UrlEncoded(&'a str),
    MultiPart(&'a str),
    Binary(Option<&'a str>),
}

impl<'a> CurlBody<'a> {
    pub(super) fn from_format(
        format: BodyFormat,
        json_text: &'a str,
        convert_json5: bool,
        text_body: &'a str,
        url_encoded_body: &'a str,
        multipart_body: &'a str,
        binary_file_name: Option<&'a str>,
    ) -> Self {
        match format {
            BodyFormat::NoBody => Self::None,
            BodyFormat::Json => Self::Json {
                text: json_text,
                convert_json5,
            },
            BodyFormat::Text => Self::Text(text_body),
            BodyFormat::UrlEncoded => Self::UrlEncoded(url_encoded_body),
            BodyFormat::MultiPart => Self::MultiPart(multipart_body),
            BodyFormat::Binary => Self::Binary(binary_file_name),
        }
    }
}

pub(super) struct CurlRequest<'a> {
    pub(super) method: HttpMethod,
    pub(super) url: &'a str,
    pub(super) headers: &'a str,
    pub(super) follow_redirects: bool,
    pub(super) timeout_seconds: Option<u32>,
    pub(super) body: CurlBody<'a>,
}

pub(super) fn format_curl(request: &CurlRequest<'_>, shell: CurlShell) -> String {
    let mut parts = vec!["curl".to_owned()];

    if request.follow_redirects {
        parts.push("-L".to_owned());
    }

    match request.method {
        HttpMethod::Get => {}
        HttpMethod::Head => parts.push("--head".to_owned()),
        method => parts.push(format!("-X{}", method.label())),
    }

    let trimmed_url = strip_line_breaks(request.url.trim());
    let url = url_with_default_scheme(&trimmed_url).unwrap_or(trimmed_url);
    parts.push(quote_arg(shell, &url));

    let body_flags = format_body_flags(&request.body, shell);
    let has_multipart_fields = matches!(request.body, CurlBody::MultiPart(_)) && !body_flags.is_empty();

    for line in request.headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = strip_line_breaks(name.trim());
        if name.is_empty() {
            continue;
        }
        let value = strip_line_breaks(value.trim());
        if name.eq_ignore_ascii_case("Accept") && value == "*/*" {
            continue;
        }
        if has_multipart_fields
            && name.eq_ignore_ascii_case("Content-Type")
            && value.eq_ignore_ascii_case("multipart/form-data")
        {
            // Let `curl -F` generate the Content-Type boundary automatically.
            continue;
        }
        let header = if value.is_empty() {
            format!("{name};")
        } else {
            format!("{name}: {value}")
        };
        parts.push("-H".to_owned());
        parts.push(quote_arg(shell, &header));
    }

    parts.extend(body_flags);

    if let Some(secs) = request.timeout_seconds.filter(|&secs| secs > 0) {
        parts.push("-m".to_owned());
        parts.push(secs.to_string());
    }

    parts.push("-k".to_owned());
    parts.push("-v".to_owned());

    parts.join(" ")
}

fn format_body_flags(body: &CurlBody<'_>, shell: CurlShell) -> Vec<String> {
    match *body {
        CurlBody::None => Vec::new(),
        CurlBody::Json {
            text,
            convert_json5,
        } => {
            if text.trim().is_empty() {
                return Vec::new();
            }
            let payload = if convert_json5 {
                compact_json5_to_json(text).unwrap_or_else(|_| collapse_single_line(text))
            } else if serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() {
                compact_json5_to_json(text).unwrap_or_else(|_| collapse_single_line(text))
            } else {
                collapse_single_line(text)
            };
            if payload.is_empty() {
                Vec::new()
            } else {
                vec!["-d".to_owned(), quote_arg(shell, &payload)]
            }
        }
        CurlBody::Text(text) => {
            if text.is_empty() {
                Vec::new()
            } else {
                vec!["-d".to_owned(), quote_arg(shell, text)]
            }
        }
        CurlBody::UrlEncoded(text) => {
            let encoded = parse_key_value_lines(text)
                .into_iter()
                .map(|(name, value)| {
                    format!("{}={}", encode_form_component(name), encode_form_component(value))
                })
                .collect::<Vec<_>>()
                .join("&");
            if encoded.is_empty() {
                Vec::new()
            } else {
                vec!["-d".to_owned(), quote_arg(shell, &encoded)]
            }
        }
        CurlBody::MultiPart(text) => parse_key_value_lines(text)
            .into_iter()
            .flat_map(|(name, value)| {
                [
                    "-F".to_owned(),
                    quote_arg(shell, &format!("{name}={value}")),
                ]
            })
            .collect(),
        CurlBody::Binary(file_name) => match file_name.filter(|name| !name.is_empty()) {
            Some(name) => vec![
                "--data-binary".to_owned(),
                quote_arg(shell, &format!("@{name}")),
            ],
            None => Vec::new(),
        },
    }
}

fn parse_key_value_lines(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter_map(|line| {
            if line.trim().is_empty() {
                return None;
            }
            let (name, value) = match line.split_once('=') {
                Some((name, value)) => (name.trim(), value),
                None => (line.trim(), ""),
            };
            (!name.is_empty()).then_some((name, value))
        })
        .collect()
}

fn encode_form_component(value: &str) -> String {
    utf8_percent_encode(value, FORM_COMPONENT)
        .to_string()
        .replace(' ', "+")
}

fn strip_line_breaks(value: &str) -> String {
    value
        .chars()
        .filter(|&ch| !matches!(ch, '\r' | '\n'))
        .collect()
}

fn collapse_single_line(value: &str) -> String {
    value
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_arg(shell: CurlShell, value: &str) -> String {
    match shell {
        CurlShell::Bash => quote_bash(value),
        CurlShell::Cmd => quote_cmd(value),
    }
}

fn quote_bash(value: &str) -> String {
    if value.contains(['\n', '\r']) {
        let mut quoted = String::with_capacity(value.len() + 3);
        quoted.push_str("$'");
        for ch in value.chars() {
            match ch {
                '\\' => quoted.push_str("\\\\"),
                '\'' => quoted.push_str("\\'"),
                '\n' => quoted.push_str("\\n"),
                '\r' => quoted.push_str("\\r"),
                '\t' => quoted.push_str("\\t"),
                _ => quoted.push(ch),
            }
        }
        quoted.push('\'');
        quoted
    } else {
        let mut quoted = String::with_capacity(value.len() + 2);
        quoted.push('\'');
        for ch in value.chars() {
            if ch == '\'' {
                quoted.push_str("'\\''");
            } else {
                quoted.push(ch);
            }
        }
        quoted.push('\'');
        quoted
    }
}

fn quote_cmd(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    let mut pending_newline = false;
    for ch in value.chars() {
        match ch {
            '\r' | '\n' => {
                pending_newline = true;
            }
            _ => {
                if pending_newline {
                    if !quoted.ends_with(['"', ' ']) {
                        quoted.push(' ');
                    }
                    pending_newline = false;
                }
                if ch == '"' {
                    quoted.push_str("\"\"");
                } else {
                    quoted.push(ch);
                }
            }
        }
    }
    quoted.push('"');
    quoted
}

#[derive(Clone, Copy)]
enum ContainerState {
    Object { expect_comma: bool },
    Array { expect_comma: bool },
}

impl ContainerState {
    fn expect_comma(&self) -> bool {
        match *self {
            Self::Object { expect_comma } | Self::Array { expect_comma } => expect_comma,
        }
    }

    fn set_expect_comma(&mut self, value: bool) {
        match self {
            Self::Object { expect_comma } | Self::Array { expect_comma } => *expect_comma = value,
        }
    }
}

fn compact_json5_to_json(source: &str) -> Result<String, &'static str> {
    let mut cursor = Json5Cursor::new(source);
    let mut output = String::with_capacity(source.len());
    let mut stack: Vec<ContainerState> = Vec::new();

    cursor.skip_ws_and_comments()?;
    match cursor.peek() {
        Some('{') => {
            cursor.bump();
            output.push('{');
            stack.push(ContainerState::Object {
                expect_comma: false,
            });
        }
        Some('[') => {
            cursor.bump();
            output.push('[');
            stack.push(ContainerState::Array {
                expect_comma: false,
            });
        }
        _ => {
            cursor.parse_scalar_or_literal(&mut output)?;
            cursor.skip_ws_and_comments()?;
            return cursor.eof().then_some(output).ok_or("Trailing tokens");
        }
    }

    while let Some(top) = stack.last_mut() {
        cursor.skip_ws_and_comments()?;
        match *top {
            ContainerState::Object { expect_comma } => {
                if cursor.peek() == Some('}') {
                    cursor.bump();
                    output.push('}');
                    stack.pop();
                    continue;
                }
                if expect_comma {
                    if cursor.peek() != Some(',') {
                        return Err("Expected comma in JSON5 object");
                    }
                    cursor.bump();
                    top.set_expect_comma(false);
                    cursor.skip_ws_and_comments()?;
                    if cursor.peek() == Some('}') {
                        cursor.bump();
                        output.push('}');
                        stack.pop();
                        continue;
                    }
                }
                if !top.expect_comma() && !output.ends_with('{') {
                    output.push(',');
                }
                cursor.parse_key(&mut output)?;
                cursor.skip_ws_and_comments()?;
                if cursor.peek() != Some(':') {
                    return Err("Expected colon after JSON5 key");
                }
                cursor.bump();
                output.push(':');
                cursor.skip_ws_and_comments()?;
                match cursor.peek() {
                    Some('{') => {
                        cursor.bump();
                        output.push('{');
                        top.set_expect_comma(true);
                        stack.push(ContainerState::Object {
                            expect_comma: false,
                        });
                    }
                    Some('[') => {
                        cursor.bump();
                        output.push('[');
                        top.set_expect_comma(true);
                        stack.push(ContainerState::Array {
                            expect_comma: false,
                        });
                    }
                    _ => {
                        cursor.parse_scalar_or_literal(&mut output)?;
                        top.set_expect_comma(true);
                    }
                }
            }
            ContainerState::Array { expect_comma } => {
                if cursor.peek() == Some(']') {
                    cursor.bump();
                    output.push(']');
                    stack.pop();
                    continue;
                }
                if expect_comma {
                    if cursor.peek() != Some(',') {
                        return Err("Expected comma in JSON5 array");
                    }
                    cursor.bump();
                    top.set_expect_comma(false);
                    cursor.skip_ws_and_comments()?;
                    if cursor.peek() == Some(']') {
                        cursor.bump();
                        output.push(']');
                        stack.pop();
                        continue;
                    }
                }
                if !top.expect_comma() && !output.ends_with('[') {
                    output.push(',');
                }
                match cursor.peek() {
                    Some('{') => {
                        cursor.bump();
                        output.push('{');
                        top.set_expect_comma(true);
                        stack.push(ContainerState::Object {
                            expect_comma: false,
                        });
                    }
                    Some('[') => {
                        cursor.bump();
                        output.push('[');
                        top.set_expect_comma(true);
                        stack.push(ContainerState::Array {
                            expect_comma: false,
                        });
                    }
                    _ => {
                        cursor.parse_scalar_or_literal(&mut output)?;
                        top.set_expect_comma(true);
                    }
                }
            }
        }
    }

    cursor.skip_ws_and_comments()?;
    cursor.eof().then_some(output).ok_or("Trailing tokens")
}

struct Json5Cursor<'a> {
    source: &'a str,
    pos: usize,
}

impl<'a> Json5Cursor<'a> {
    fn new(source: &'a str) -> Self {
        Self { source, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.source[self.pos..]
    }

    fn eof(&self) -> bool {
        self.pos >= self.source.len()
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), &'static str> {
        loop {
            while let Some(ch) = self.peek() {
                if is_json5_whitespace(ch) {
                    self.pos += ch.len_utf8();
                } else {
                    break;
                }
            }
            if self.rest().starts_with("//") {
                self.pos += 2;
                while let Some(ch) = self.bump() {
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                }
            } else if self.rest().starts_with("/*") {
                self.pos += 2;
                let Some(end) = self.rest().find("*/") else {
                    return Err("Unterminated block comment");
                };
                self.pos += end + 2;
            } else {
                return Ok(());
            }
        }
    }

    fn parse_key(&mut self, output: &mut String) -> Result<(), &'static str> {
        match self.peek() {
            Some('"' | '\'') => self.parse_string(output),
            Some(_) => self.parse_identifier_key(output),
            None => Err("Unexpected EOF expecting key"),
        }
    }

    fn parse_scalar_or_literal(&mut self, output: &mut String) -> Result<(), &'static str> {
        match self.peek() {
            Some('"' | '\'') => self.parse_string(output),
            Some('t') if self.eat_keyword("true") => {
                output.push_str("true");
                Ok(())
            }
            Some('f') if self.eat_keyword("false") => {
                output.push_str("false");
                Ok(())
            }
            Some('n') if self.eat_keyword("null") => {
                output.push_str("null");
                Ok(())
            }
            Some(_) => self.parse_number(output),
            None => Err("Unexpected EOF expecting value"),
        }
    }

    fn eat_keyword(&mut self, kw: &str) -> bool {
        let Some(after) = self.rest().strip_prefix(kw) else {
            return false;
        };
        if after
            .chars()
            .next()
            .is_some_and(is_json5_ident_continue)
        {
            return false;
        }
        self.pos += kw.len();
        true
    }

    fn parse_identifier_key(&mut self, output: &mut String) -> Result<(), &'static str> {
        let start = self.pos;
        let first = self.peek().ok_or("Expected key")?;
        if first == '\\' {
            if !self.rest().starts_with("\\u") {
                return Err("Invalid key escape");
            }
        } else if !is_json5_ident_start(first) {
            return Err("Invalid JSON5 key");
        }
        let mut raw = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\\' {
                if !self.rest().starts_with("\\u") {
                    return Err("Invalid identifier escape");
                }
                self.pos += 2;
                let hex = self
                    .rest()
                    .get(..4)
                    .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("Invalid identifier unicode escape")?;
                self.pos += 4;
                raw.push_str("\\u");
                raw.push_str(hex);
            } else if is_json5_ident_continue(ch) {
                self.pos += ch.len_utf8();
                raw.push(ch);
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err("Empty JSON5 key");
        }
        if !raw.contains('\\') {
            output.push_str(&serde_json::to_string(&raw).map_err(|_| "JSON encode failed")?);
        } else {
            output.push('"');
            for ch in raw.chars() {
                if ch == '"' {
                    output.push_str("\\\"");
                } else {
                    output.push(ch);
                }
            }
            output.push('"');
        }
        Ok(())
    }

    fn parse_string(&mut self, output: &mut String) -> Result<(), &'static str> {
        let delimiter = self.bump().ok_or("Missing string quote")?;
        if !matches!(delimiter, '"' | '\'') {
            return Err("Invalid string quote");
        }
        output.push('"');
        loop {
            let ch = self.bump().ok_or("Unterminated JSON5 string")?;
            if ch == delimiter {
                output.push('"');
                return Ok(());
            }
            if ch == '\n' || ch == '\r' {
                return Err("Unescaped newline in JSON5 string");
            }
            if ch != '\\' {
                write_json_char(ch, output);
                continue;
            }
            let esc = self.bump().ok_or("Incomplete escape sequence")?;
            match esc {
                'u' | 'x' => {
                    let count = if esc == 'x' { 2 } else { 4 };
                    output.push_str(if esc == 'x' { "\\u00" } else { "\\u" });
                    for _ in 0..count {
                        let digit = self
                            .bump()
                            .filter(char::is_ascii_hexdigit)
                            .ok_or("Invalid hex escape")?;
                        output.push(digit);
                    }
                }
                '\'' | '"' | '\\' | '/' => write_json_char(esc, output),
                'b' | 'f' | 'n' | 'r' | 't' => {
                    output.push('\\');
                    output.push(esc);
                }
                'v' => output.push_str("\\u000b"),
                '0' if !self.peek().is_some_and(|next| next.is_ascii_digit()) => {
                    output.push_str("\\u0000");
                }
                '\n' | '\u{2028}' | '\u{2029}' => {}
                '\r' => {
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                }
                '0'..='9' => return Err("Invalid numeric escape"),
                other => write_json_char(other, output),
            }
        }
    }

    fn parse_number(&mut self, output: &mut String) -> Result<(), &'static str> {
        let start = self.pos;
        if matches!(self.peek(), Some('+' | '-')) {
            self.bump();
        }
        if self.eat_keyword("Infinity") || self.eat_keyword("NaN") {
            output.push_str("null");
            return Ok(());
        }
        if self.rest().starts_with("0x") || self.rest().starts_with("0X") {
            self.pos += 2;
            let hex_start = self.pos;
            while self.peek().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                self.bump();
            }
            if self.pos == hex_start {
                return Err("Invalid hex literal");
            }
            let negative = self.source[start..].starts_with('-');
            let hex = &self.source[hex_start..self.pos];
            let mut decimal = vec![0u32];
            for ch in hex.chars() {
                let mut carry = ch.to_digit(16).ok_or("Invalid hex digit")? as u64;
                for limb in &mut decimal {
                    let val = *limb as u64 * 16 + carry;
                    *limb = (val % 1_000_000_000) as u32;
                    carry = val / 1_000_000_000;
                }
                if carry > 0 {
                    decimal.push(carry as u32);
                }
            }
            if negative {
                output.push('-');
            }
            let _ = write!(output, "{}", decimal.last().unwrap());
            for limb in decimal[..decimal.len() - 1].iter().rev() {
                let _ = write!(output, "{limb:09}");
            }
            return Ok(());
        }

        let num_start = self.pos;
        let mut has_int_digits = false;
        while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
            self.bump();
            has_int_digits = true;
        }
        let mut has_dot = false;
        let mut has_frac_digits = false;
        if self.peek() == Some('.') {
            has_dot = true;
            self.bump();
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
                has_frac_digits = true;
            }
        }
        if !has_int_digits && !has_frac_digits {
            return Err("Invalid number");
        }
        let mantissa_end = self.pos;
        if matches!(self.peek(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let exp_digits_start = self.pos;
            while self.peek().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
            if self.pos == exp_digits_start {
                return Err("Invalid exponent");
            }
        }

        if self.source[start..].starts_with('-') {
            output.push('-');
        }
        let mantissa = &self.source[num_start..mantissa_end];
        if !has_int_digits {
            output.push('0');
        }
        if has_dot && !has_frac_digits {
            output.push_str(&mantissa[..mantissa.len() - 1]);
        } else {
            output.push_str(mantissa);
        }
        output.push_str(&self.source[mantissa_end..self.pos]);
        Ok(())
    }
}

fn write_json_char(ch: char, output: &mut String) {
    match ch {
        '"' => output.push_str("\\\""),
        '\\' => output.push_str("\\\\"),
        '\n' => output.push_str("\\n"),
        '\r' => output.push_str("\\r"),
        '\t' => output.push_str("\\t"),
        '\u{8}' => output.push_str("\\b"),
        '\u{c}' => output.push_str("\\f"),
        ch if ch < ' ' => {
            let _ = write!(output, "\\u{:04x}", ch as u32);
        }
        ch => output.push(ch),
    }
}

fn is_json5_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{feff}'
}

fn is_json5_ident_start(ch: char) -> bool {
    ch.is_alphabetic() || matches!(ch, '_' | '$')
}

fn is_json5_ident_continue(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$' | '\u{200c}' | '\u{200d}')
}

#[cfg(test)]
mod tests {
    use super::{CurlBody, CurlRequest, CurlShell, format_curl};
    use crate::client::HttpMethod;

    #[test]
    fn formats_methods_flags_and_urls() {
        let get = format_curl(
            &CurlRequest {
                method: HttpMethod::Get,
                url: "example.com/items?a=1&b=2",
                headers: "Accept: */*\nAccept: application/json",
                follow_redirects: true,
                timeout_seconds: Some(15),
                body: CurlBody::None,
            },
            CurlShell::Bash,
        );
        assert_eq!(
            get,
            "curl -L 'http://example.com/items?a=1&b=2' -H 'Accept: application/json' -m 15 -k -v"
        );

        let head = format_curl(
            &CurlRequest {
                method: HttpMethod::Head,
                url: "https://example.com/health",
                headers: "accept: */*",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::None,
            },
            CurlShell::Cmd,
        );
        assert_eq!(head, r#"curl --head "https://example.com/health" -k -v"#);

        for (method, expected_flag) in [
            (HttpMethod::Post, "-XPOST"),
            (HttpMethod::Put, "-XPUT"),
            (HttpMethod::Patch, "-XPATCH"),
            (HttpMethod::Delete, "-XDELETE"),
            (HttpMethod::Options, "-XOPTIONS"),
        ] {
            let cmd = format_curl(
                &CurlRequest {
                    method,
                    url: "https://example.com",
                    headers: "",
                    follow_redirects: false,
                    timeout_seconds: None,
                    body: CurlBody::None,
                },
                CurlShell::Bash,
            );
            assert_eq!(cmd, format!("curl {expected_flag} 'https://example.com' -k -v"));
        }
    }

    #[test]
    fn escapes_cmd_double_quotes_and_bash_single_quotes_on_one_line() {
        let json5 = "{\n  // keep key order\n  z_key: 'it\\'s ok',\n  a_num: .5,\n  hex: 0xff,\n  list: [1, 2,],\n}";
        let cmd_out = format_curl(
            &CurlRequest {
                method: HttpMethod::Post,
                url: "https://api.example.com/v1/echo?pct=%20",
                headers: "Content-Type: application/json\nX-Quoted: \"v\"\nX-Empty: ",
                follow_redirects: false,
                timeout_seconds: Some(0),
                body: CurlBody::Json {
                    text: json5,
                    convert_json5: true,
                },
            },
            CurlShell::Cmd,
        );
        assert!(!cmd_out.contains(['\n', '\r']));
        assert_eq!(
            cmd_out,
            r#"curl -XPOST "https://api.example.com/v1/echo?pct=%20" -H "Content-Type: application/json" -H "X-Quoted: ""v""" -H "X-Empty;" -d "{""z_key"":""it's ok"",""a_num"":0.5,""hex"":255,""list"":[1,2]}" -k -v"#
        );

        let bash_out = format_curl(
            &CurlRequest {
                method: HttpMethod::Post,
                url: "https://api.example.com/v1/echo",
                headers: "X-Quote: O'Reilly",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::Json {
                    text: json5,
                    convert_json5: true,
                },
            },
            CurlShell::Bash,
        );
        assert!(!bash_out.contains(['\n', '\r']));
        assert_eq!(
            bash_out,
            "curl -XPOST 'https://api.example.com/v1/echo' -H 'X-Quote: O'\\''Reilly' -d '{\"z_key\":\"it'\\''s ok\",\"a_num\":0.5,\"hex\":255,\"list\":[1,2]}' -k -v"
        );
    }

    #[test]
    fn preserves_raw_json5_when_convert_is_disabled_and_validates_strict_json() {
        let raw_json5 = "{\n  unquoted: 'hello',\n}";
        let raw = format_curl(
            &CurlRequest {
                method: HttpMethod::Put,
                url: "https://example.com",
                headers: "",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::Json {
                    text: raw_json5,
                    convert_json5: false,
                },
            },
            CurlShell::Cmd,
        );
        assert_eq!(
            raw,
            r#"curl -XPUT "https://example.com" -d "{ unquoted: 'hello', }" -k -v"#
        );

        let strict_json = "{\n  \"z\": 1,\n  \"a\": \"two\"\n}";
        let strict = format_curl(
            &CurlRequest {
                method: HttpMethod::Put,
                url: "https://example.com",
                headers: "",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::Json {
                    text: strict_json,
                    convert_json5: false,
                },
            },
            CurlShell::Cmd,
        );
        assert_eq!(
            strict,
            r#"curl -XPUT "https://example.com" -d "{""z"":1,""a"":""two""}" -k -v"#
        );
    }

    #[test]
    fn formats_text_urlencoded_multipart_and_binary_bodies() {
        let text_bash = format_curl(
            &CurlRequest {
                method: HttpMethod::Post,
                url: "https://example.com/text",
                headers: "",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::Text("line 1\nline '2'"),
            },
            CurlShell::Bash,
        );
        assert!(!text_bash.contains(['\n', '\r']));
        assert_eq!(
            text_bash,
            r#"curl -XPOST 'https://example.com/text' -d $'line 1\nline \'2\'' -k -v"#
        );

        let text_cmd = format_curl(
            &CurlRequest {
                method: HttpMethod::Post,
                url: "https://example.com/text",
                headers: "",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::Text("say \"hi\"\r\nnext line"),
            },
            CurlShell::Cmd,
        );
        assert!(!text_cmd.contains(['\n', '\r']));
        assert_eq!(
            text_cmd,
            r#"curl -XPOST "https://example.com/text" -d "say ""hi"" next line" -k -v"#
        );

        let form = format_curl(
            &CurlRequest {
                method: HttpMethod::Post,
                url: "https://example.com/form",
                headers: "Content-Type: application/x-www-form-urlencoded",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::UrlEncoded("name = Jane Doe \n token = a+b=c "),
            },
            CurlShell::Bash,
        );
        assert_eq!(
            form,
            "curl -XPOST 'https://example.com/form' -H 'Content-Type: application/x-www-form-urlencoded' -d 'name=+Jane+Doe+&token=+a%2Bb%3Dc+' -k -v"
        );

        let multipart = format_curl(
            &CurlRequest {
                method: HttpMethod::Post,
                url: "https://example.com/upload",
                headers: "Content-Type: multipart/form-data\nX-Trace: 1",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::MultiPart("field = \"quoted\""),
            },
            CurlShell::Cmd,
        );
        assert_eq!(
            multipart,
            r#"curl -XPOST "https://example.com/upload" -H "X-Trace: 1" -F "field= ""quoted""" -k -v"#
        );

        let binary = format_curl(
            &CurlRequest {
                method: HttpMethod::Put,
                url: "https://example.com/bin",
                headers: "Content-Type: application/octet-stream",
                follow_redirects: false,
                timeout_seconds: None,
                body: CurlBody::Binary(Some("payload \"1\".bin")),
            },
            CurlShell::Cmd,
        );
        assert_eq!(
            binary,
            r#"curl -XPUT "https://example.com/bin" -H "Content-Type: application/octet-stream" --data-binary "@payload ""1"".bin" -k -v"#
        );
    }
}
