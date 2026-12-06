//! Reads a `curl` command line back into request fields.
//!
//! This is the inverse of [`crate::curl::format_curl`]. It understands the Bash
//! and Windows `cmd` quoting that function writes, plus the common shapes of
//! commands copied from documentation and browser developer tools.

use std::{iter::Peekable, str::Chars};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::de::IgnoredAny;

use crate::{
    client::{BodyFormat, HttpMethod},
    query::url_with_default_scheme,
};

/// Clipboard text beyond this size is never treated as a command.
const MAX_COMMAND_BYTES: usize = 8 * 1024 * 1024;
const MAX_TIMEOUT_SECONDS: f64 = 999.0;
/// `--data-urlencode` keeps only the RFC 3986 unreserved characters.
const URLENCODE_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');
/// Short options that mark a command as an HTTP request.
const HTTP_SHORT_OPTIONS: &str = "XHdFIGLuAebm";
const URL_ENCODED_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ParsedCurlRequest {
    pub(super) method: HttpMethod,
    pub(super) url: String,
    /// Header rows in command order. `Cookie` appears once, merged from `-b`.
    pub(super) headers: Vec<(String, String)>,
    pub(super) body_format: BodyFormat,
    /// JSON and text source, or one `name=value` line per field.
    pub(super) body: String,
    pub(super) follow_redirects: Option<bool>,
    pub(super) timeout_seconds: Option<u32>,
}

impl ParsedCurlRequest {
    pub(super) fn header_text(&self) -> String {
        self.headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Reports whether `text` is a `curl` command that makes an HTTP request.
pub(super) fn looks_like_curl(text: &str) -> bool {
    command_arguments(text).is_some_and(|arguments| has_http_evidence(&arguments))
}

pub(super) fn parse_curl(text: &str) -> Result<ParsedCurlRequest, String> {
    let arguments = command_arguments(text)
        .ok_or_else(|| "The clipboard does not contain a cURL command.".to_owned())?;
    let mut options = Options::default();
    let mut arguments = arguments.into_iter();
    let mut only_positional = false;
    while let Some(argument) = arguments.next() {
        if only_positional || argument == "-" || !argument.starts_with('-') {
            options.positional.push(argument);
        } else if argument == "--" {
            only_positional = true;
        } else if let Some(long) = argument.strip_prefix("--") {
            let (name, inline_value) = long
                .split_once('=')
                .map_or((long, None), |(name, value)| (name, Some(value)));
            let option = long_option(name);
            let value = option
                .takes_value()
                .then(|| inline_value.map(str::to_owned).or_else(|| arguments.next()))
                .flatten();
            options.apply(option, value);
        } else {
            let cluster = &argument[1..];
            for (index, flag) in cluster.char_indices() {
                let option = short_option(flag);
                if !option.takes_value() {
                    options.apply(option, None);
                    continue;
                }
                let attached = &cluster[index + flag.len_utf8()..];
                let value = if attached.is_empty() {
                    arguments.next()
                } else {
                    Some(attached.to_owned())
                };
                options.apply(option, value);
                break;
            }
        }
    }
    options.finish()
}

fn command_arguments(text: &str) -> Option<Vec<String>> {
    if text.len() > MAX_COMMAND_BYTES {
        return None;
    }
    let text = strip_prompt(text);
    // Skip tokenizing unrelated clipboard text, which is by far the common case.
    let head = text.get(..text.len().min(512)).unwrap_or(text);
    if !head.to_ascii_lowercase().contains("curl") {
        return None;
    }
    let mut tokens = tokenize(text);
    if tokens.is_empty() || !is_curl_word(&tokens[0]) {
        return None;
    }
    tokens.remove(0);
    Some(tokens)
}

fn strip_prompt(text: &str) -> &str {
    let text = text.trim_start_matches('\u{FEFF}').trim_start();
    if let Some(stripped) = ["$ ", "> ", "% "]
        .iter()
        .find_map(|prompt| text.strip_prefix(prompt))
    {
        return stripped.trim_start();
    }
    if let Some((prefix, rest)) = text.split_once('>') {
        let prefix = prefix.trim_end();
        let after = rest.trim_start();
        let looks_like_shell_prompt = (prefix.starts_with("PS ") && prefix.contains(':'))
            || (prefix.len() >= 2 && prefix.as_bytes()[1] == b':');
        let rest_is_curl = rest.starts_with(char::is_whitespace)
            && after
                .split_whitespace()
                .next()
                .is_some_and(is_curl_word);
        if looks_like_shell_prompt && rest_is_curl {
            return after;
        }
    }
    text
}

fn is_curl_word(word: &str) -> bool {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.eq_ignore_ascii_case("curl") || name.eq_ignore_ascii_case("curl.exe")
}

fn has_http_evidence(arguments: &[String]) -> bool {
    arguments.iter().any(|argument| {
        if let Some(long) = argument.strip_prefix("--") {
            let name = long.split_once('=').map_or(long, |(name, _)| name);
            matches!(
                name,
                "url"
                    | "request"
                    | "header"
                    | "head"
                    | "get"
                    | "location"
                    | "location-trusted"
                    | "user"
                    | "user-agent"
                    | "referer"
                    | "cookie"
                    | "json"
                    | "max-time"
                    | "oauth2-bearer"
            ) || name.starts_with("data")
                || name.starts_with("form")
        } else if let Some(cluster) = argument.strip_prefix('-') {
            cluster.chars().any(|flag| HTTP_SHORT_OPTIONS.contains(flag))
        } else {
            is_url_like(argument)
        }
    })
}

fn is_url_like(value: &str) -> bool {
    let has_scheme = |scheme: &str| {
        value
            .get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    };
    if has_scheme("http://") || has_scheme("https://") {
        return true;
    }
    if value.contains(char::is_whitespace) || url_with_default_scheme(value).is_none() {
        return false;
    }
    let authority = value.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.starts_with('[') {
        return true;
    }
    let (host, port) = authority
        .split_once(':')
        .map_or((authority, None), |(host, port)| (host, Some(port)));
    let host = host.strip_suffix('.').unwrap_or(host);
    let is_ipv4 = host.parse::<std::net::Ipv4Addr>().is_ok();
    let is_domain = host.contains('.')
        && host.rsplit('.').next().is_some_and(|top_level| {
            top_level.len() >= 2 && top_level.chars().all(|ch| ch.is_ascii_alphabetic())
        });
    let has_valid_port = port.is_some_and(|port| {
        !port.is_empty()
            && port.parse::<u16>().is_ok()
            && host.len() >= 2
            && host
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.'))
    });
    host.eq_ignore_ascii_case("localhost") || is_ipv4 || is_domain || has_valid_port
}

// ---------------------------------------------------------------------------
// Tokenizing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quoting {
    Bash,
    /// `cmd`: `""` is a quote inside quotes and backslashes are literal, which
    /// is exactly what `format_curl` writes.
    Cmd,
    /// Browser exports for `cmd` escape quotes as `^"` and `\^"`, so the unescaped
    /// text follows the Windows C runtime rules `curl.exe` parses its command line by.
    CmdRuntime,
}

fn tokenize(text: &str) -> Vec<String> {
    match detect_quoting(text) {
        Quoting::Bash => tokenize_bash(text),
        Quoting::Cmd => split_arguments(&unescape_cmd(text), false),
        Quoting::CmdRuntime => split_arguments(&unescape_cmd(text), true),
    }
}

fn detect_quoting(text: &str) -> Quoting {
    if has_cmd_quote_escape(text) {
        return Quoting::Cmd;
    }
    if text.contains("^\"") {
        return Quoting::CmdRuntime;
    }
    let has_cmd_syntax = has_line_continuation(text, '^') || has_unquoted_cmd_escape(text);
    if has_cmd_syntax {
        return if text.contains("\\\"") {
            Quoting::CmdRuntime
        } else {
            Quoting::Cmd
        };
    }
    Quoting::Bash
}

fn has_line_continuation(text: &str, marker: char) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == marker && consume_line_continuation(&mut chars) {
            return true;
        }
    }
    false
}

fn has_unquoted_cmd_escape(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    let mut double_quoted = false;
    let mut single_quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if !single_quoted => double_quoted = !double_quoted,
            '\'' if !double_quoted => single_quoted = !single_quoted,
            '^' if !double_quoted && !single_quoted => {
                if matches!(chars.peek(), Some('&' | '|' | '<' | '>' | '%' | '^')) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Finds a doubled quote inside a double-quoted span, which only `cmd` writes.
fn has_cmd_quote_escape(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => return true,
            '"' => quoted = !quoted,
            '\'' if !quoted => {
                for next in chars.by_ref() {
                    if next == '\'' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

fn consume_line_continuation(chars: &mut Peekable<Chars<'_>>) -> bool {
    let mut lookahead = chars.clone();
    while matches!(lookahead.peek(), Some(' ' | '\t')) {
        lookahead.next();
    }
    match lookahead.next() {
        Some('\n') => {
            *chars = lookahead;
            true
        }
        Some('\r') => {
            if lookahead.peek() == Some(&'\n') {
                lookahead.next();
            }
            *chars = lookahead;
            true
        }
        _ => false,
    }
}

fn tokenize_bash(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            _ if ch.is_whitespace() => {
                if started {
                    tokens.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            '\\' => {
                if consume_line_continuation(&mut chars) {
                    continue;
                }
                match chars.next() {
                    Some(next) => {
                        current.push(next);
                        started = true;
                    }
                    None => {
                        current.push('\\');
                        started = true;
                    }
                }
            }
            '\'' => {
                started = true;
                for next in chars.by_ref() {
                    if next == '\'' {
                        break;
                    }
                    current.push(next);
                }
            }
            '"' => {
                started = true;
                read_bash_double_quoted(&mut chars, &mut current);
            }
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                started = true;
                read_ansi_c_quoted(&mut chars, &mut current);
            }
            // Anything after a pipe, redirect or command separator is not curl's.
            '|' | ';' | '&' | '>' | '<' => break,
            _ => {
                current.push(ch);
                started = true;
            }
        }
    }
    if started {
        tokens.push(current);
    }
    tokens
}

fn read_bash_double_quoted(chars: &mut Peekable<Chars<'_>>, output: &mut String) {
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return,
            '\\' => {
                if consume_line_continuation(chars) {
                    continue;
                }
                match chars.peek().copied() {
                    Some(next @ ('"' | '\\' | '$' | '`')) => {
                        chars.next();
                        output.push(next);
                    }
                    _ => output.push('\\'),
                }
            }
            _ => output.push(ch),
        }
    }
}

/// Reads the body of `$'...'`, where `\xHH` bytes may form UTF-8 sequences.
fn read_ansi_c_quoted(chars: &mut Peekable<Chars<'_>>, output: &mut String) {
    let mut bytes = Vec::new();
    let push_char = |bytes: &mut Vec<u8>, ch: char| {
        let mut buffer = [0; 4];
        bytes.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
    };
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => break,
            '\\' => match chars.next() {
                None => break,
                Some('n') => bytes.push(b'\n'),
                Some('r') => bytes.push(b'\r'),
                Some('t') => bytes.push(b'\t'),
                Some('a') => bytes.push(0x07),
                Some('b') => bytes.push(0x08),
                Some('e' | 'E') => bytes.push(0x1b),
                Some('f') => bytes.push(0x0c),
                Some('v') => bytes.push(0x0b),
                Some(escaped @ ('\\' | '\'' | '"' | '?')) => push_char(&mut bytes, escaped),
                Some('x') => match read_digits(chars, 16, 2) {
                    Some(value) => bytes.push(value as u8),
                    None => bytes.extend_from_slice(b"\\x"),
                },
                Some(first @ '0'..='7') => {
                    let mut value = first.to_digit(8).unwrap_or(0);
                    for _ in 0..2 {
                        let Some(digit) = chars.peek().and_then(|ch| ch.to_digit(8)) else {
                            break;
                        };
                        chars.next();
                        value = value * 8 + digit;
                    }
                    bytes.push(value as u8);
                }
                Some(marker @ ('u' | 'U')) => {
                    let width = if marker == 'u' { 4 } else { 8 };
                    match read_digits(chars, 16, width).and_then(char::from_u32) {
                        Some(decoded) => push_char(&mut bytes, decoded),
                        None => push_char(&mut bytes, marker),
                    }
                }
                Some(other) => {
                    bytes.push(b'\\');
                    push_char(&mut bytes, other);
                }
            },
            _ => push_char(&mut bytes, ch),
        }
    }
    output.push_str(&String::from_utf8_lossy(&bytes));
}

fn read_digits(chars: &mut Peekable<Chars<'_>>, radix: u32, max: usize) -> Option<u32> {
    let mut value = None;
    for _ in 0..max {
        let Some(digit) = chars.peek().and_then(|ch| ch.to_digit(radix)) else {
            break;
        };
        chars.next();
        value = Some(value.unwrap_or(0) * radix + digit);
    }
    value
}

/// Removes the `cmd` escapes: `^` outside quotes and `^<newline>` continuations.
fn unescape_cmd(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                output.push(ch);
            }
            '^' if !quoted => {
                if consume_line_continuation(&mut chars) {
                    continue;
                }
                if let Some(escaped) = chars.next() {
                    output.push(escaped);
                }
            }
            _ => output.push(ch),
        }
    }
    output
}

/// Splits arguments on spaces outside quotes. With `backslash_escapes` it follows
/// the Windows C runtime rules, where `\"` is a literal quote.
fn split_arguments(text: &str, backslash_escapes: bool) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut arguments = Vec::new();
    let mut index = 0;
    loop {
        while chars.get(index).is_some_and(|ch| ch.is_whitespace()) {
            index += 1;
        }
        if index >= chars.len() {
            return arguments;
        }
        let mut argument = String::new();
        let mut quoted = false;
        while let Some(&ch) = chars.get(index) {
            if ch.is_whitespace() && !quoted {
                break;
            }
            match ch {
                '\\' if backslash_escapes => {
                    let start = index;
                    while chars.get(index) == Some(&'\\') {
                        index += 1;
                    }
                    let count = index - start;
                    if chars.get(index) == Some(&'"') {
                        argument.extend(std::iter::repeat_n('\\', count / 2));
                        if count % 2 == 1 {
                            argument.push('"');
                            index += 1;
                        }
                    } else {
                        argument.extend(std::iter::repeat_n('\\', count));
                    }
                }
                '"' => {
                    index += 1;
                    if quoted && chars.get(index) == Some(&'"') {
                        argument.push('"');
                        index += 1;
                    } else {
                        quoted = !quoted;
                    }
                }
                _ => {
                    argument.push(ch);
                    index += 1;
                }
            }
        }
        arguments.push(argument);
    }
}

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DataSource {
    /// `-d` and `--data`: a leading `@` names a file.
    Text,
    /// `--data-raw`: always literal.
    Raw,
    /// `--data-urlencode`.
    Encoded,
}

#[derive(Clone, Copy)]
enum Opt {
    Method,
    Head,
    Get,
    Url,
    Header,
    Cookie,
    UserAgent,
    Referer,
    User,
    Bearer,
    Location,
    MaxTime,
    Data(DataSource),
    Form,
    Json,
    Ignored { takes_value: bool },
}

impl Opt {
    fn takes_value(self) -> bool {
        match self {
            Self::Head | Self::Get | Self::Location => false,
            Self::Ignored { takes_value } => takes_value,
            _ => true,
        }
    }
}

fn short_option(flag: char) -> Opt {
    match flag {
        'X' => Opt::Method,
        'I' => Opt::Head,
        'G' => Opt::Get,
        'H' => Opt::Header,
        'b' => Opt::Cookie,
        'A' => Opt::UserAgent,
        'e' => Opt::Referer,
        'u' => Opt::User,
        'L' => Opt::Location,
        'm' => Opt::MaxTime,
        'd' => Opt::Data(DataSource::Text),
        'F' => Opt::Form,
        // -c cookie jar, -C resume, -D dump header, -E cert, -K config, -o output,
        // -P ftp port, -Q quote, -r range, -t telnet, -T upload, -U proxy user,
        // -w write-out, -x proxy, -y/-Y speed limits, -z time condition.
        'c' | 'C' | 'D' | 'E' | 'K' | 'o' | 'P' | 'Q' | 'r' | 't' | 'T' | 'U' | 'w' | 'x'
        | 'y' | 'Y' | 'z' => Opt::Ignored { takes_value: true },
        _ => Opt::Ignored { takes_value: false },
    }
}

fn long_option(name: &str) -> Opt {
    match name {
        "request" => Opt::Method,
        "head" => Opt::Head,
        "get" => Opt::Get,
        "url" => Opt::Url,
        "header" => Opt::Header,
        "cookie" => Opt::Cookie,
        "user-agent" => Opt::UserAgent,
        "referer" => Opt::Referer,
        "user" => Opt::User,
        "oauth2-bearer" => Opt::Bearer,
        "location" | "location-trusted" => Opt::Location,
        "max-time" => Opt::MaxTime,
        "data" | "data-ascii" | "data-binary" => Opt::Data(DataSource::Text),
        "data-raw" => Opt::Data(DataSource::Raw),
        "data-urlencode" => Opt::Data(DataSource::Encoded),
        "form" | "form-string" => Opt::Form,
        "json" => Opt::Json,
        "alt-svc" | "aws-sigv4" | "cacert" | "capath" | "cert" | "cert-type" | "ciphers"
        | "config" | "connect-timeout" | "connect-to" | "continue-at" | "cookie-jar" | "crlfile"
        | "dns-servers" | "dump-header" | "egd-file" | "engine" | "expect100-timeout"
        | "happy-eyeballs-timeout-ms" | "hsts" | "interface" | "keepalive-time" | "key"
        | "key-type" | "limit-rate" | "local-port" | "max-filesize" | "max-redirs" | "netrc-file"
        | "noproxy" | "output" | "output-dir" | "pass" | "pinnedpubkey" | "proxy"
        | "proxy-cacert" | "proxy-cert" | "proxy-header" | "proxy-key" | "proxy-user" | "quote"
        | "range" | "rate" | "request-target" | "resolve" | "retry" | "retry-delay"
        | "retry-max-time" | "sasl-authzid" | "service-name" | "socks5" | "speed-limit"
        | "speed-time" | "tftp-blksize" | "time-cond" | "tls-max" | "trace" | "trace-ascii"
        | "trace-time" | "unix-socket" | "upload-file" | "variable" | "write-out" => {
            Opt::Ignored { takes_value: true }
        }
        _ => Opt::Ignored { takes_value: false },
    }
}

enum DataPiece {
    Text(String),
    Encoded(String),
    File(String),
}

impl DataPiece {
    fn new(source: DataSource, value: String) -> Self {
        match source {
            DataSource::Raw => Self::Text(value),
            DataSource::Text => match value.strip_prefix('@') {
                Some(name) => Self::File(name.to_owned()),
                None => Self::Text(value),
            },
            DataSource::Encoded => match value.split_once('=') {
                Some(("", content)) => Self::Encoded(encode_content(content)),
                Some((name, content)) => {
                    Self::Encoded(format!("{name}={}", encode_content(content)))
                }
                None => match value.strip_prefix('@') {
                    Some(name) => Self::File(name.to_owned()),
                    None if value.contains('@') => Self::Text(value),
                    None => Self::Encoded(encode_content(&value)),
                },
            },
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Text(text) | Self::Encoded(text) => text.clone(),
            Self::File(name) => format!("@{name}"),
        }
    }
}

fn encode_content(content: &str) -> String {
    utf8_percent_encode(content, URLENCODE_COMPONENT).to_string()
}

#[derive(Default)]
struct Options {
    method: Option<String>,
    head: bool,
    get: bool,
    urls: Vec<String>,
    positional: Vec<String>,
    headers: Vec<(String, String)>,
    cookies: Vec<String>,
    user_agent: Option<String>,
    referer: Option<String>,
    user: Option<String>,
    bearer: Option<String>,
    follow_redirects: bool,
    timeout_seconds: Option<u32>,
    data: Vec<DataPiece>,
    form: Vec<String>,
    json: bool,
}

impl Options {
    fn apply(&mut self, option: Opt, value: Option<String>) {
        match (option, value) {
            (Opt::Head, _) => self.head = true,
            (Opt::Get, _) => self.get = true,
            (Opt::Location, _) => self.follow_redirects = true,
            (Opt::Method, Some(value)) => self.method = Some(value),
            (Opt::Url, Some(value)) => self.urls.push(value),
            (Opt::Header, Some(value)) => self.headers.extend(parse_header(&value)),
            // A cookie argument without `=` names a cookie jar file.
            (Opt::Cookie, Some(value)) if value.contains('=') => self.cookies.push(value),
            (Opt::UserAgent, Some(value)) => self.user_agent = Some(value),
            (Opt::Referer, Some(value)) => {
                self.referer = Some(value.split(";auto").next().unwrap_or(&value).to_owned());
            }
            (Opt::User, Some(value)) => self.user = Some(value),
            (Opt::Bearer, Some(value)) => self.bearer = Some(value),
            (Opt::MaxTime, Some(value)) => self.timeout_seconds = parse_timeout(&value),
            (Opt::Data(source), Some(value)) => self.data.push(DataPiece::new(source, value)),
            (Opt::Form, Some(value)) => self.form.push(value),
            (Opt::Json, Some(value)) => {
                self.json = true;
                self.data.push(DataPiece::new(DataSource::Raw, value));
            }
            _ => {}
        }
    }

    fn finish(mut self) -> Result<ParsedCurlRequest, String> {
        let url = self.take_url()?;
        let explicit_method = self.method.take().map(|name| method_from_name(&name));
        let explicit_method = explicit_method.transpose()?;

        merge_cookies(&mut self.headers, &self.cookies);
        let mut defaults = Vec::new();
        defaults.extend(
            self.user_agent
                .take()
                .map(|agent| ("User-Agent".to_owned(), agent)),
        );
        defaults.extend(self.referer.take().map(|url| ("Referer".to_owned(), url)));
        defaults.extend(self.authorization());
        if self.json {
            defaults.push(("Accept".to_owned(), "application/json".to_owned()));
            defaults.push(("Content-Type".to_owned(), "application/json".to_owned()));
        }
        for (name, value) in defaults {
            if !self.has_header(&name) {
                self.headers.push((name, value));
            }
        }

        let content_type = self
            .headers
            .iter()
            .rev()
            .find(|(name, _)| name.eq_ignore_ascii_case("Content-Type"))
            .map(|(_, value)| value.to_ascii_lowercase());
        let has_form = !self.form.is_empty();
        let mut url = url;
        let (body_format, body) = if has_form {
            (BodyFormat::MultiPart, multipart_lines(&self.form))
        } else if self.data.is_empty() {
            (BodyFormat::NoBody, String::new())
        } else if self.get {
            let query = join_data(&self.data);
            url = append_query(&url, &query);
            (BodyFormat::NoBody, String::new())
        } else {
            classify_data(&self.data, content_type.as_deref())
        };

        // curl posts form fields and `-d` data unless `-G` moves the data into the URL.
        let sends_body = has_form || (!self.get && !self.data.is_empty());
        let method = explicit_method.unwrap_or(if self.head {
            HttpMethod::Head
        } else if sends_body {
            HttpMethod::Post
        } else {
            HttpMethod::Get
        });

        if !self.has_header("Content-Type")
            && let Some(content_type) = default_content_type(body_format)
        {
            self.headers
                .push(("Content-Type".to_owned(), content_type.to_owned()));
        }

        Ok(ParsedCurlRequest {
            method,
            url,
            headers: self.headers,
            body_format,
            body,
            follow_redirects: self.follow_redirects.then_some(true),
            timeout_seconds: self.timeout_seconds,
        })
    }

    fn take_url(&mut self) -> Result<String, String> {
        let url = self
            .urls
            .first()
            .or_else(|| self.positional.iter().find(|value| value.contains("://")))
            .or_else(|| self.positional.first())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        url.ok_or_else(|| "The cURL command does not contain a URL.".to_owned())
    }

    fn has_header(&self, name: &str) -> bool {
        self.headers
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(name))
    }

    fn authorization(&self) -> Option<(String, String)> {
        if let Some(user) = &self.user {
            let credentials = if user.contains(':') {
                user.clone()
            } else {
                format!("{user}:")
            };
            return Some((
                "Authorization".to_owned(),
                format!("Basic {}", base64(credentials.as_bytes())),
            ));
        }
        self.bearer
            .as_ref()
            .map(|token| ("Authorization".to_owned(), format!("Bearer {token}")))
    }
}

fn parse_header(value: &str) -> Option<(String, String)> {
    let value = value.trim();
    if value.starts_with('@') {
        return None;
    }
    let clean = |text: &str| text.chars().filter(|ch| !matches!(ch, '\r' | '\n')).collect();
    match value.split_once(':') {
        // `Name:` removes a header curl would send, so there is nothing to import.
        Some((name, rest)) if !name.trim().is_empty() && !rest.trim().is_empty() => {
            Some((clean(name.trim()), clean(rest.trim())))
        }
        Some(_) => None,
        // `Name;` sends the header with an empty value.
        None => value
            .strip_suffix(';')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| (clean(name), String::new())),
    }
}

fn merge_cookies(headers: &mut Vec<(String, String)>, cookies: &[String]) {
    let is_cookie = |name: &str| name.eq_ignore_ascii_case("Cookie");
    let first = headers.iter().position(|(name, _)| is_cookie(name));
    let mut parts = Vec::new();
    headers.retain(|(name, value)| {
        if !is_cookie(name) {
            return true;
        }
        if !value.trim().is_empty() {
            parts.push(value.trim().to_owned());
        }
        false
    });
    parts.extend(
        cookies
            .iter()
            .map(|cookie| cookie.trim().to_owned())
            .filter(|cookie| !cookie.is_empty()),
    );
    if parts.is_empty() {
        return;
    }
    let index = first.map_or(headers.len(), |index| index.min(headers.len()));
    headers.insert(index, ("Cookie".to_owned(), parts.join("; ")));
}

fn method_from_name(name: &str) -> Result<HttpMethod, String> {
    Ok(match name.trim().to_ascii_uppercase().as_str() {
        "GET" => HttpMethod::Get,
        "POST" => HttpMethod::Post,
        "PUT" => HttpMethod::Put,
        "PATCH" => HttpMethod::Patch,
        "DELETE" => HttpMethod::Delete,
        "HEAD" => HttpMethod::Head,
        "OPTIONS" => HttpMethod::Options,
        _ => return Err(format!("The HTTP method {} is not supported.", name.trim())),
    })
}

fn parse_timeout(value: &str) -> Option<u32> {
    let seconds: f64 = value.trim().parse().ok()?;
    (seconds.is_finite() && seconds > 0.0).then(|| seconds.ceil().min(MAX_TIMEOUT_SECONDS) as u32)
}

fn join_data(data: &[DataPiece]) -> String {
    data.iter().map(DataPiece::text).collect::<Vec<_>>().join("&")
}

fn append_query(url: &str, query: &str) -> String {
    let (location, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let separator = if !location.contains('?') {
        "?"
    } else if location.ends_with(['?', '&']) {
        ""
    } else {
        "&"
    };
    format!("{location}{separator}{query}{fragment}")
}

fn multipart_lines(fields: &[String]) -> String {
    fields
        .iter()
        .map(|field| {
            let field = field.replace("\r\n", " ").replace(['\r', '\n'], " ");
            if field.contains('=') {
                field
            } else {
                format!("{field}=")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn classify_data(data: &[DataPiece], content_type: Option<&str>) -> (BodyFormat, String) {
    if let [DataPiece::File(_)] = data {
        // The browser cannot read a file path, so the attachment stays unselected.
        return (BodyFormat::Binary, String::new());
    }
    let body = join_data(data);
    if body.is_empty() {
        return (BodyFormat::NoBody, body);
    }
    let looks_like_json = {
        let trimmed = body.trim_start();
        trimmed.starts_with(['{', '['])
            && serde_json::from_str::<IgnoredAny>(&body).is_ok()
    };
    let encoded = data.iter().all(|piece| matches!(piece, DataPiece::Encoded(_)));
    match content_type {
        Some(content_type) if content_type.contains(URL_ENCODED_CONTENT_TYPE) => {
            (BodyFormat::UrlEncoded, url_encoded_lines(&body))
        }
        Some(content_type) if content_type.contains("json") => (BodyFormat::Json, body),
        Some(content_type) if content_type.contains("multipart/") => (BodyFormat::Text, body),
        _ if looks_like_json => (BodyFormat::Json, body),
        None if encoded => (BodyFormat::UrlEncoded, url_encoded_lines(&body)),
        _ => (BodyFormat::Text, body),
    }
}

fn default_content_type(format: BodyFormat) -> Option<&'static str> {
    match format {
        BodyFormat::NoBody => None,
        // Without a Content-Type, curl sends form data. Keep that behavior explicit.
        BodyFormat::Text => Some(URL_ENCODED_CONTENT_TYPE),
        format => format.content_type(),
    }
}

fn url_encoded_lines(body: &str) -> String {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            format!("{}={}", decode_form(name, true), decode_form(value, false))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decodes `+` and percent escapes, keeping the ones a one-line field cannot hold.
fn decode_form(component: &str, is_name: bool) -> String {
    let bytes = component.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' => {
                let value = component
                    .get(index + 1..index + 3)
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok());
                match value {
                    Some(byte)
                        if matches!(byte, b'\r' | b'\n') || (is_name && byte == b'=') =>
                    {
                        decoded.extend_from_slice(&bytes[index..index + 3]);
                        index += 2;
                    }
                    Some(byte) => {
                        decoded.push(byte);
                        index += 2;
                    }
                    None => decoded.push(b'%'),
                }
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let bits = chunk
            .iter()
            .enumerate()
            .fold(0u32, |bits, (index, byte)| bits | u32::from(*byte) << (16 - 8 * index));
        for position in 0..4 {
            if position <= chunk.len() {
                output.push(char::from(ALPHABET[(bits >> (18 - 6 * position)) as usize & 63]));
            } else {
                output.push('=');
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curl::{CurlBody, CurlRequest, CurlShell, format_curl};

    fn parse(command: &str) -> ParsedCurlRequest {
        parse_curl(command).unwrap_or_else(|error| panic!("{command}: {error}"))
    }

    fn header<'a>(request: &'a ParsedCurlRequest, name: &str) -> Option<&'a str> {
        request
            .headers
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn round_trip(
        shell: CurlShell,
        method: HttpMethod,
        url: &str,
        headers: &str,
        body: CurlBody<'_>,
    ) -> ParsedCurlRequest {
        let command = format_curl(
            &CurlRequest {
                method,
                url,
                headers,
                follow_redirects: false,
                timeout_seconds: None,
                body,
            },
            shell,
        );
        parse(&command)
    }

    #[test]
    fn detects_http_curl_commands() {
        for command in [
            "curl https://example.com",
            "  curl -X POST https://example.com/items",
            "\n\tcurl example.com",
            "$ curl -H 'Accept: text/plain' localhost:8080/ping",
            "> curl.exe \"https://example.com\"",
            "CURL --url https://example.com",
            "curl -I http://127.0.0.1:3000",
            "curl -sSL https://example.com/install.sh",
            "/usr/bin/curl -d @body.json https://example.com",
            "C:\\Windows\\System32\\curl.exe -XPOST \"https://example.com\"",
            "curl 'https://example.com/a?b=1&c=2' \\\n  -H 'X-Trace: 1' \\\n  --data-raw '{\"a\":1}'",
            "curl \"https://example.com/a\" ^\n  -H \"X-Trace: 1\" ^\n  -d \"{\"\"a\"\":1}\"",
            "curl https://example.com | jq .",
        ] {
            assert!(looks_like_curl(command), "{command:?}");
        }
    }

    #[test]
    fn rejects_prose_and_other_clipboard_text() {
        for text in [
            "",
            "   \n",
            "curl",
            "curl up on the couch",
            "curl the couch.",
            "curl -v",
            "curl --help",
            "curling https://example.com",
            "I use curl https://example.com daily",
            "https://example.com",
            "echo curl https://example.com",
            "{\"curl\": \"https://example.com\"}",
        ] {
            assert!(!looks_like_curl(text), "{text:?}");
        }
        assert!(!looks_like_curl(&format!(
            "curl https://example.com {}",
            "x".repeat(MAX_COMMAND_BYTES)
        )));
    }

    #[test]
    fn defaults_the_method_from_the_body() {
        let get = parse("curl https://example.com/a");
        assert_eq!(get.method, HttpMethod::Get);
        assert_eq!(get.body_format, BodyFormat::NoBody);
        assert!(get.headers.is_empty());
        assert_eq!(get.follow_redirects, None);
        assert_eq!(get.timeout_seconds, None);

        let post = parse("curl https://example.com/a -d 'a=1'");
        assert_eq!(post.method, HttpMethod::Post);
        let put = parse("curl -X put https://example.com/a -d 'a=1'");
        assert_eq!(put.method, HttpMethod::Put);
        let attached = parse("curl -XDELETE https://example.com/a");
        assert_eq!(attached.method, HttpMethod::Delete);
        let long = parse("curl --request PATCH --url https://example.com/a");
        assert_eq!(long.method, HttpMethod::Patch);
        assert_eq!(long.url, "https://example.com/a");
        let form = parse("curl https://example.com/a -F a=1");
        assert_eq!(form.method, HttpMethod::Post);
        let empty = parse("curl https://example.com/a -d ''");
        assert_eq!(empty.method, HttpMethod::Post);
        assert_eq!(empty.body_format, BodyFormat::NoBody);
    }

    #[test]
    fn reports_unusable_commands() {
        assert_eq!(
            parse_curl("curl -v"),
            Err("The cURL command does not contain a URL.".to_owned())
        );
        assert_eq!(
            parse_curl("curl -X PROPFIND https://example.com"),
            Err("The HTTP method PROPFIND is not supported.".to_owned())
        );
        assert_eq!(
            parse_curl("wget https://example.com"),
            Err("The clipboard does not contain a cURL command.".to_owned())
        );
    }

    #[test]
    fn tokenizes_bash_quoting() {
        assert_eq!(
            tokenize("curl 'it'\\''s' \"say \\\"hi\\\" \\\\ \\$HOME\" plain\\ word"),
            ["curl", "it's", "say \"hi\" \\ $HOME", "plain word"]
        );
        assert_eq!(
            tokenize("curl $'a\\nb\\r\\t\\\\\\'c' $'\\u00e9\\xe2\\x82\\xac' ''"),
            ["curl", "a\nb\r\t\\'c", "é€", ""]
        );
        assert_eq!(
            tokenize("curl one \\\n  two \\\r\n  three"),
            ["curl", "one", "two", "three"]
        );
        assert_eq!(
            tokenize("curl one | jq . ; echo done"),
            ["curl", "one"]
        );
    }

    #[test]
    fn tokenizes_cmd_quoting() {
        assert_eq!(
            tokenize("curl \"say \"\"hi\"\" now\" \"\" -d \"{\"\"a\"\":1}\""),
            ["curl", "say \"hi\" now", "", "-d", "{\"a\":1}"]
        );
        assert_eq!(
            tokenize("curl ^\n  \"https://example.com\" ^\r\n  -H \"A: b^c\""),
            ["curl", "https://example.com", "-H", "A: b^c"]
        );
        // Browsers escape the quotes themselves instead of quoting the span.
        assert_eq!(
            tokenize("curl ^\"https://example.com/x^\" -H ^\"A: b^\" ^& done"),
            ["curl", "https://example.com/x", "-H", "A: b", "&", "done"]
        );
        assert_eq!(
            split_arguments("curl \"a\\\"b\" \"c\\\\\" d \\\\x", true),
            ["curl", "a\"b", "c\\", "d", "\\\\x"]
        );
        // Without browser escapes, a backslash is just a character.
        assert_eq!(
            tokenize("curl \"C:\\dir\\\" \"a\"\"b\""),
            ["curl", "C:\\dir\\", "a\"b"]
        );
    }

    #[test]
    fn round_trips_json_in_both_shells() {
        for shell in [CurlShell::Bash, CurlShell::Cmd] {
            let parsed = round_trip(
                shell,
                HttpMethod::Post,
                "https://example.com/items?page=2&tag=a%20b",
                "Content-Type: application/json\nX-Trace: 1\nCookie: a=1; b=2",
                CurlBody::Json {
                    text: "{\n  \"name\": \"it's \\\"x\\\"\",\n  \"n\": [1, 2]\n}",
                    convert_json5: false,
                },
            );
            assert_eq!(parsed.method, HttpMethod::Post);
            assert_eq!(parsed.url, "https://example.com/items?page=2&tag=a%20b");
            assert_eq!(
                parsed.headers,
                [
                    ("Content-Type".to_owned(), "application/json".to_owned()),
                    ("X-Trace".to_owned(), "1".to_owned()),
                    ("Cookie".to_owned(), "a=1; b=2".to_owned()),
                ]
            );
            assert_eq!(parsed.body_format, BodyFormat::Json);
            assert_eq!(parsed.body, "{\"name\":\"it's \\\"x\\\"\",\"n\":[1,2]}");
            assert_eq!(
                parsed.header_text(),
                "Content-Type: application/json\nX-Trace: 1\nCookie: a=1; b=2"
            );
        }
    }

    #[test]
    fn round_trips_request_settings_and_methods() {
        for shell in [CurlShell::Bash, CurlShell::Cmd] {
            let command = format_curl(
                &CurlRequest {
                    method: HttpMethod::Head,
                    url: "example.com/ping",
                    headers: "X-Empty:\nAccept: */*",
                    follow_redirects: true,
                    timeout_seconds: Some(12),
                    body: CurlBody::None,
                },
                shell,
            );
            let parsed = parse(&command);
            assert_eq!(parsed.method, HttpMethod::Head);
            assert_eq!(parsed.url, "http://example.com/ping");
            assert_eq!(parsed.headers, [("X-Empty".to_owned(), String::new())]);
            assert_eq!(parsed.body_format, BodyFormat::NoBody);
            assert_eq!(parsed.follow_redirects, Some(true));
            assert_eq!(parsed.timeout_seconds, Some(12));
        }
        for method in [
            HttpMethod::Get,
            HttpMethod::Put,
            HttpMethod::Patch,
            HttpMethod::Delete,
            HttpMethod::Options,
        ] {
            let parsed = round_trip(
                CurlShell::Bash,
                method,
                "https://example.com/",
                "",
                CurlBody::None,
            );
            assert_eq!(parsed.method, method);
        }
    }

    #[test]
    fn round_trips_form_bodies() {
        for shell in [CurlShell::Bash, CurlShell::Cmd] {
            let encoded = round_trip(
                shell,
                HttpMethod::Post,
                "https://example.com/form",
                "Content-Type: application/x-www-form-urlencoded",
                CurlBody::UrlEncoded("name = Jane Doe \n token = a+b=c \n plain"),
            );
            assert_eq!(encoded.body_format, BodyFormat::UrlEncoded);
            assert_eq!(encoded.body, "name= Jane Doe \ntoken= a+b=c \nplain=");

            let multipart = round_trip(
                shell,
                HttpMethod::Post,
                "https://example.com/upload",
                "X-Trace: 1\nContent-Type: multipart/form-data",
                CurlBody::MultiPart("field = \"quoted\"\nname=Jane\nfile=@report.pdf"),
            );
            assert_eq!(multipart.body_format, BodyFormat::MultiPart);
            assert_eq!(multipart.body, "field= \"quoted\"\nname=Jane\nfile=@report.pdf");
            assert_eq!(header(&multipart, "X-Trace"), Some("1"));
            assert_eq!(
                header(&multipart, "Content-Type"),
                Some("multipart/form-data")
            );
        }
    }

    #[test]
    fn round_trips_text_and_binary_bodies() {
        let text = round_trip(
            CurlShell::Cmd,
            HttpMethod::Put,
            "https://example.com/text",
            "Content-Type: text/plain",
            CurlBody::Text("say \"hi\"\r\nnext line"),
        );
        assert_eq!(text.body_format, BodyFormat::Text);
        assert_eq!(text.body, "say \"hi\" next line");
        assert_eq!(header(&text, "Content-Type"), Some("text/plain"));

        let multiline = round_trip(
            CurlShell::Bash,
            HttpMethod::Post,
            "https://example.com/text",
            "Content-Type: text/plain",
            CurlBody::Text("one\ntwo 'three'"),
        );
        assert_eq!(multiline.body, "one\ntwo 'three'");

        let binary = round_trip(
            CurlShell::Cmd,
            HttpMethod::Put,
            "https://example.com/bin",
            "Content-Type: application/octet-stream",
            CurlBody::Binary(Some("payload \"1\".bin")),
        );
        assert_eq!(binary.body_format, BodyFormat::Binary);
        assert!(binary.body.is_empty());
        assert_eq!(
            header(&binary, "Content-Type"),
            Some("application/octet-stream")
        );
    }

    #[test]
    fn infers_the_body_format() {
        let json_header = parse("curl https://e.com -H 'Content-Type: application/vnd.api+json' -d 'not json'");
        assert_eq!(json_header.body_format, BodyFormat::Json);
        assert_eq!(json_header.body, "not json");

        let shaped = parse("curl https://e.com -d '[1, 2]'");
        assert_eq!(shaped.body_format, BodyFormat::Json);
        assert_eq!(header(&shaped, "Content-Type"), Some("application/json"));

        let broken = parse("curl https://e.com -d '{oops'");
        assert_eq!(broken.body_format, BodyFormat::Text);
        assert_eq!(
            header(&broken, "Content-Type"),
            Some("application/x-www-form-urlencoded")
        );

        let explicit = parse("curl https://e.com -H 'content-type: text/plain' -d '{\"a\":1}'");
        assert_eq!(explicit.body_format, BodyFormat::Json);
        assert_eq!(header(&explicit, "Content-Type"), Some("text/plain"));

        let urlencoded = parse(
            "curl https://e.com -H 'Content-Type: application/x-www-form-urlencoded' -d 'a=1&b=x%20y+z%0Aw&c%3Dd=2'",
        );
        assert_eq!(urlencoded.body_format, BodyFormat::UrlEncoded);
        assert_eq!(urlencoded.body, "a=1\nb=x y z%0Aw\nc%3Dd=2");

        let encoded_flag = parse("curl https://e.com --data-urlencode 'name=John Doe' --data-urlencode 'q=a&b' --data-urlencode '=x y'");
        assert_eq!(encoded_flag.body_format, BodyFormat::UrlEncoded);
        assert_eq!(encoded_flag.body, "name=John Doe\nq=a&b\nx y=");

        let joined = parse("curl https://e.com -d a=1 --data-raw @b --data-binary 'c=3'");
        assert_eq!(joined.body_format, BodyFormat::Text);
        assert_eq!(joined.body, "a=1&@b&c=3");

        let file = parse("curl https://e.com --data-binary @payload.bin");
        assert_eq!(file.body_format, BodyFormat::Binary);
    }

    #[test]
    fn imports_get_head_redirect_and_timeout_flags() {
        let query = parse("curl -G https://example.com/s?x=1#top -d q=a --data-urlencode 'r=b c'");
        assert_eq!(query.method, HttpMethod::Get);
        assert_eq!(query.url, "https://example.com/s?x=1&q=a&r=b%20c#top");
        assert_eq!(query.body_format, BodyFormat::NoBody);
        assert!(query.headers.is_empty());

        let bare = parse("curl -G https://example.com/s -d q=a");
        assert_eq!(bare.url, "https://example.com/s?q=a");

        let head = parse("curl -I https://example.com");
        assert_eq!(head.method, HttpMethod::Head);
        let long_head = parse("curl --head https://example.com");
        assert_eq!(long_head.method, HttpMethod::Head);
        let overridden = parse("curl -I -X OPTIONS https://example.com");
        assert_eq!(overridden.method, HttpMethod::Options);

        let timed = parse("curl -L -m 2.5 https://example.com");
        assert_eq!(timed.follow_redirects, Some(true));
        assert_eq!(timed.timeout_seconds, Some(3));
        let long = parse("curl --location --max-time 30 https://example.com");
        assert_eq!(long.follow_redirects, Some(true));
        assert_eq!(long.timeout_seconds, Some(30));
        let clustered = parse("curl -sSLm5 https://example.com");
        assert_eq!(clustered.follow_redirects, Some(true));
        assert_eq!(clustered.timeout_seconds, Some(5));
        let clamped = parse("curl -m 100000 https://example.com");
        assert_eq!(clamped.timeout_seconds, Some(999));
        assert_eq!(parse("curl -m 0 https://example.com").timeout_seconds, None);
    }

    #[test]
    fn imports_headers_and_credentials() {
        let request = parse(
            "curl https://example.com -H\"Accept: text/html\" -H 'X-Empty;' -H 'Dropped:' \
             -H 'X-Url: https://a.example/b' -H @headers.txt \
             -A 'agent/1.0' -e 'https://ref.example/;auto' -u 'jane:s3cret'",
        );
        assert_eq!(
            request.headers,
            [
                ("Accept".to_owned(), "text/html".to_owned()),
                ("X-Empty".to_owned(), String::new()),
                ("X-Url".to_owned(), "https://a.example/b".to_owned()),
                ("User-Agent".to_owned(), "agent/1.0".to_owned()),
                ("Referer".to_owned(), "https://ref.example/".to_owned()),
                ("Authorization".to_owned(), "Basic amFuZTpzM2NyZXQ=".to_owned()),
            ]
        );

        let explicit = parse(
            "curl https://example.com -u a:b -H 'authorization: Bearer t' -A x -H 'user-agent: y'",
        );
        assert_eq!(explicit.headers.len(), 2);
        assert_eq!(header(&explicit, "Authorization"), Some("Bearer t"));
        assert_eq!(header(&explicit, "User-Agent"), Some("y"));

        let user_only = parse("curl --user jane https://example.com --oauth2-bearer ignored");
        assert_eq!(
            header(&user_only, "Authorization"),
            Some("Basic amFuZTo=")
        );
        let bearer = parse("curl --oauth2-bearer tok https://example.com");
        assert_eq!(header(&bearer, "Authorization"), Some("Bearer tok"));
    }

    #[test]
    fn merges_cookies_into_one_header() {
        let request = parse(
            "curl https://example.com -H 'A: 1' -H 'Cookie: a=1' -b 'b=2; c=3' -H 'cookie: d=4' --cookie 'jar.txt' -H 'Z: 9'",
        );
        assert_eq!(
            request.headers,
            [
                ("A".to_owned(), "1".to_owned()),
                ("Cookie".to_owned(), "a=1; d=4; b=2; c=3".to_owned()),
                ("Z".to_owned(), "9".to_owned()),
            ]
        );
        let only_flag = parse("curl -b 'sid=abc' https://example.com -H 'A: 1'");
        assert_eq!(
            only_flag.headers,
            [
                ("A".to_owned(), "1".to_owned()),
                ("Cookie".to_owned(), "sid=abc".to_owned()),
            ]
        );
    }

    #[test]
    fn json_option_sets_the_content_type() {
        let request = parse("curl --json '{\"a\":1}' https://example.com");
        assert_eq!(request.method, HttpMethod::Post);
        assert_eq!(request.body_format, BodyFormat::Json);
        assert_eq!(header(&request, "Content-Type"), Some("application/json"));
        assert_eq!(header(&request, "Accept"), Some("application/json"));
    }

    #[test]
    fn skips_options_that_do_not_affect_the_request() {
        let request = parse(
            "curl -k -v -s -S -i -g --compressed --http1.1 --connect-timeout 5 --retry 3 \
             -o out.bin --cacert ca.pem -x http://proxy:8080 --no-keepalive https://example.com/a \
             --insecure 2>/dev/null",
        );
        assert_eq!(request.url, "https://example.com/a");
        assert_eq!(request.method, HttpMethod::Get);
        assert!(request.headers.is_empty());

        let after_separator = parse("curl -- https://example.com/-x -v");
        assert_eq!(after_separator.url, "https://example.com/-x");
    }

    #[test]
    fn imports_multiline_browser_style_commands() {
        let bash = parse(
            "curl 'https://example.com/api?x=1' \\\n  -H 'accept: application/json' \\\n  -H 'content-type: application/json' \\\n  --data-raw $'{\"text\":\"line\\none\"}' \\\n  --compressed",
        );
        assert_eq!(bash.method, HttpMethod::Post);
        assert_eq!(bash.url, "https://example.com/api?x=1");
        assert_eq!(bash.body_format, BodyFormat::Json);
        assert_eq!(bash.body, "{\"text\":\"line\none\"}");

        let cmd = parse(
            "curl ^\"https://example.com/api^\" ^\n  -H ^\"accept: application/json^\" ^\n  -H ^\"content-type: application/json^\" ^\n  --data-raw ^\"^{^\\^\"a^\\^\":1^}^\"",
        );
        assert_eq!(cmd.method, HttpMethod::Post);
        assert_eq!(cmd.url, "https://example.com/api");
        assert_eq!(cmd.body_format, BodyFormat::Json);
        assert_eq!(cmd.body, "{\"a\":1}");
    }

    #[test]
    fn imports_firefox_cmd_inline_flags_prompts_and_host_ports() {
        let firefox_cmd = parse(
            "curl \"https://example.com/api\" ^  \n  -X POST ^\n  -H \"Content-Type: application/json\" ^\n  --data-raw \"{\\\"a\\\":1,\\\"b\\\":\\\"hi\\\"}\"",
        );
        assert_eq!(firefox_cmd.method, HttpMethod::Post);
        assert_eq!(firefox_cmd.url, "https://example.com/api");
        assert_eq!(firefox_cmd.body_format, BodyFormat::Json);
        assert_eq!(firefox_cmd.body, "{\"a\":1,\"b\":\"hi\"}");

        let inline_long = parse(
            "\u{FEFF}PS C:\\work> curl.exe --request=PUT --url=https://example.com/v1 --header=\"X-Key: abc\" --data-raw='{\"ok\":true}'",
        );
        assert_eq!(inline_long.method, HttpMethod::Put);
        assert_eq!(inline_long.url, "https://example.com/v1");
        assert_eq!(header(&inline_long, "X-Key"), Some("abc"));
        assert_eq!(inline_long.body_format, BodyFormat::Json);
        assert_eq!(inline_long.body, "{\"ok\":true}");

        let cmd_prompt = parse("C:\\Users\\dev> curl https://example.com/q?a=1^&b=2");
        assert_eq!(cmd_prompt.url, "https://example.com/q?a=1&b=2");

        let host_port = parse("curl api-box:8080/health");
        assert_eq!(host_port.url, "api-box:8080/health");
        assert!(looks_like_curl("C:\\Users\\dev> curl https://example.com/q?a=1^&b=2"));
        assert!(looks_like_curl("curl api-box:8080/health"));
        assert!(looks_like_curl("curl --url=https://example.com"));

        let spaced_bash = parse("curl https://example.com \\\t \n  -H 'X-Test: 1'");
        assert_eq!(header(&spaced_bash, "X-Test"), Some("1"));
    }

    #[test]
    fn encodes_base64() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
            ("user:pass", "dXNlcjpwYXNz"),
        ] {
            assert_eq!(base64(input.as_bytes()), expected);
        }
    }
}
