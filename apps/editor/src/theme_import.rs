//! Reads editor themes made for other applications: VS Code, JetBrains IDEs,
//! Zed, TextMate and Sublime Text, and Base16. Only what shows in a JSON
//! document is used. Free of GPUI types, like `themes`.

use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Map, Value};

use crate::themes::{Rgb, Source, Theme, contrast};

const NOT_A_THEME: &str = "No theme was found in this file.";
/// Limits the memory a compressed file can take.
const MAX_FILE_SIZE: usize = 32 << 20;
/// The manifest in the archive of a VS Code extension.
const MANIFEST: &str = "extension/package.json";

/// The themes of a file, which can hold several of them.
pub(super) fn import(file_name: &str, bytes: &[u8]) -> Result<Vec<Theme>, String> {
    let mut themes = if bytes.starts_with(b"PK") {
        Archive::open(bytes)
            .ok_or("This archive cannot be read.")?
            .themes()
    } else {
        file_themes(file_name, &decode(bytes).ok_or(NOT_A_THEME)?)?
    };
    let mut ids = HashSet::new();
    themes.retain(|theme| ids.insert(theme.id.clone()));
    if themes.is_empty() {
        return Err(NOT_A_THEME.into());
    }
    Ok(themes)
}

/// The themes of a VS Code extension of which only these files were loaded.
pub(super) fn import_extension(files: &HashMap<String, String>) -> Vec<Theme> {
    extension_themes(MANIFEST, &|path| files.get(path).cloned())
}

fn decode(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.trim_start_matches('\u{feff}').to_owned())
}

fn file_themes(path: &str, text: &str) -> Result<Vec<Theme>, String> {
    let fallback = title(path);
    let theme = if text.trim_start().starts_with('<') {
        if text.contains("<plist") {
            TokenTheme::read(path, text, &|_| None, 0).map(|theme| theme.convert(&fallback, None))
        } else {
            jetbrains(text, &fallback)
        }
    } else if let Some(json) = parse_json(text) {
        if json.get("themes").is_some_and(Value::is_array) {
            return Ok(zed(&json));
        }
        if json.get("editorScheme").is_some() || json.get("ui").is_some() {
            return Err(
                "The editor colors of this JetBrains theme are in another file. \
                 Import its .xml or .icls file, or the .jar or .zip file of the plugin."
                    .into(),
            );
        }
        TokenTheme::read(path, text, &|_| None, 0).map(|theme| theme.convert(&fallback, None))
    } else {
        base16(text, &fallback)
    };
    theme
        .map(|theme| vec![theme])
        .ok_or_else(|| NOT_A_THEME.into())
}

/// A name for a theme without one, from its file name.
fn title(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let stem = stem.strip_suffix("-color-theme").unwrap_or(stem);
    let words: Vec<String> = stem
        .split(['-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut letters = word.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        })
        .collect();
    if words.is_empty() {
        "Custom theme".into()
    } else {
        words.join(" ")
    }
}

/// `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA`, with the opacity from 0 to 1.
fn parse_color(text: &str) -> Option<(Rgb, f32)> {
    let digits = text.trim().trim_start_matches('#');
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let double = |value: u32| {
        [12, 8, 4, 0]
            .into_iter()
            .fold(0, |color, shift| color << 8 | (value >> shift & 0xf) * 0x11)
    };
    let (color, alpha) = match digits.len() {
        3 => (double(value), 0xff),
        4 => (double(value) >> 8, double(value) & 0xff),
        6 => (value, 0xff),
        8 => (value >> 8, value & 0xff),
        _ => return None,
    };
    Some((color, alpha as f32 / 255.))
}

fn blend((color, alpha): (Rgb, f32), background: Rgb) -> Rgb {
    crate::themes::mix(background, color, alpha)
}

/// JSON which may have comments and trailing commas.
fn parse_json(text: &str) -> Option<Value> {
    let mut json = Vec::with_capacity(text.len());
    let mut bytes = text.bytes().peekable();
    // Position of a comma which is only followed by spaces and comments.
    let mut comma = None;
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                json.push(byte);
                while let Some(byte) = bytes.next() {
                    json.push(byte);
                    match byte {
                        b'\\' => json.extend(bytes.next()),
                        b'"' => break,
                        _ => {}
                    }
                }
            }
            b'/' if bytes.peek() == Some(&b'/') => {
                while bytes.next_if(|byte| *byte != b'\n').is_some() {}
                continue;
            }
            b'/' if bytes.peek() == Some(&b'*') => {
                bytes.next();
                let mut previous = 0;
                for byte in bytes.by_ref() {
                    if previous == b'*' && byte == b'/' {
                        break;
                    }
                    previous = byte;
                }
                continue;
            }
            b'}' | b']' => {
                if let Some(comma) = comma {
                    json[comma] = b' ';
                }
                json.push(byte);
            }
            _ => json.push(byte),
        }
        if byte == b',' {
            comma = Some(json.len() - 1);
        } else if !byte.is_ascii_whitespace() {
            comma = None;
        }
    }
    serde_json::from_slice(&json).ok().filter(Value::is_object)
}

/// A color for a TextMate scope, such as `string.quoted.double`.
struct Rule {
    /// The scope, after the ones it must be inside of.
    path: Vec<String>,
    excluded: Option<String>,
    color: (Rgb, f32),
}

impl Rule {
    fn parse(selector: &str, color: (Rgb, f32)) -> Option<Self> {
        let (path, excluded) = match selector.split_once(" -") {
            Some((path, excluded)) => (path, Some(excluded.trim().to_owned())),
            None => (selector, None),
        };
        let path: Vec<String> = path
            .split_whitespace()
            .filter(|part| *part != ">")
            .map(str::to_owned)
            .collect();
        (!path.is_empty()).then_some(Self {
            path,
            excluded,
            color,
        })
    }

    /// How closely this rule describes the last of the nested scopes.
    fn rank(&self, scopes: &[&str]) -> Option<(usize, usize)> {
        let matches = |scope: &str, selector: &str| {
            scope
                .strip_prefix(selector)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        };
        if let Some(excluded) = &self.excluded
            && scopes.iter().any(|scope| matches(scope, excluded))
        {
            return None;
        }
        let (scope, outer) = scopes.split_last()?;
        let (target, parents) = self.path.split_last()?;
        if !matches(scope, target) {
            return None;
        }
        let mut outer = outer.iter();
        parents
            .iter()
            .rev()
            .all(|parent| outer.by_ref().rev().any(|scope| matches(scope, parent)))
            .then(|| (target.len(), parents.iter().map(String::len).sum()))
    }
}

/// A VS Code or TextMate theme.
#[derive(Default)]
struct TokenTheme {
    name: Option<String>,
    dark: Option<bool>,
    colors: Map<String, Value>,
    rules: Vec<Rule>,
}

impl TokenTheme {
    /// `files` finds the other files a theme can refer to.
    fn read(
        path: &str,
        text: &str,
        files: &dyn Fn(&str) -> Option<String>,
        depth: usize,
    ) -> Option<Self> {
        let value = if text.trim_start().starts_with('<') {
            parse_plist(text)?
        } else {
            parse_json(text)?
        };
        let other = |name: &str| {
            let path = join(path, name);
            let text = files(&path).filter(|_| depth < 4)?;
            Self::read(&path, &text, files, depth + 1)
        };
        let dark = match value["type"].as_str() {
            Some("light" | "hcLight") => Some(false),
            Some("dark" | "hc" | "hcDark") => Some(true),
            _ => None,
        };
        let mut theme = match value["include"].as_str() {
            Some(name) => other(name).unwrap_or_else(|| Self::vscode_default(dark != Some(false))),
            None => Self::default(),
        };
        theme.dark = dark.or(theme.dark);
        theme.name = value["name"].as_str().map(str::to_owned).or(theme.name);
        if let Some(colors) = value["colors"].as_object() {
            theme.colors.extend(colors.clone());
        }
        let tokens = [&value["tokenColors"], &value["settings"]]
            .into_iter()
            .find(|tokens| !tokens.is_null());
        match tokens {
            Some(Value::String(name)) => {
                if let Some(tokens) = other(name) {
                    for (key, color) in tokens.colors {
                        theme.colors.entry(key).or_insert(color);
                    }
                    theme.rules.extend(tokens.rules);
                }
            }
            Some(Value::Array(tokens)) => {
                for token in tokens {
                    theme.add_token(token);
                }
            }
            _ => {}
        }
        (!theme.colors.is_empty() || !theme.rules.is_empty()).then_some(theme)
    }

    fn add_token(&mut self, token: &Value) {
        let settings = &token["settings"];
        let scopes: Vec<&str> = match &token["scope"] {
            Value::String(scopes) => scopes.split(',').collect(),
            Value::Array(scopes) => scopes
                .iter()
                .filter_map(Value::as_str)
                .flat_map(|scopes| scopes.split(','))
                .collect(),
            _ => Vec::new(),
        };
        if scopes.iter().all(|scope| scope.trim().is_empty()) {
            for (from, to) in [
                ("background", "editor.background"),
                ("foreground", "editor.foreground"),
                ("caret", "editorCursor.foreground"),
                ("selection", "editor.selectionBackground"),
                ("lineHighlight", "editor.lineHighlightBackground"),
                ("gutterForeground", "editorLineNumber.foreground"),
                ("findHighlight", "editor.findMatchBackground"),
            ] {
                if let Some(color) = settings.get(from) {
                    self.colors.entry(to).or_insert_with(|| color.clone());
                }
            }
        } else if let Some(color) = settings["foreground"].as_str().and_then(parse_color) {
            self.rules
                .extend(scopes.iter().filter_map(|scope| Rule::parse(scope, color)));
        }
    }

    /// The base of the themes which come with VS Code.
    fn vscode_default(dark: bool) -> Self {
        let colors = if dark {
            [0x6a9955, 0x9cdcfe, 0xce9178, 0xd7ba7d, 0xb5cea8, 0x569cd6]
        } else {
            [0x008000, 0x0451a5, 0xa31515, 0xee0000, 0x098658, 0x0000ff]
        };
        let scopes = [
            "comment",
            "support.type.property-name",
            "string",
            "constant.character.escape",
            "constant.numeric",
            "constant.language",
        ];
        Self {
            rules: std::iter::zip(scopes, colors)
                .filter_map(|(scope, color)| Rule::parse(scope, (color, 1.)))
                .collect(),
            ..Self::default()
        }
    }

    /// The color of the last of the nested scopes, or else of an outer one.
    fn scope(&self, scopes: &[&str]) -> Option<(Rgb, f32)> {
        let scopes = [&["source.json", "meta.structure.dictionary.json"], scopes].concat();
        (1..=scopes.len()).rev().find_map(|end| {
            self.rules
                .iter()
                .enumerate()
                .filter_map(|(ix, rule)| Some(((rule.rank(&scopes[..end])?, ix), rule.color)))
                .max_by_key(|(rank, _)| *rank)
                .map(|(_, color)| color)
        })
    }

    fn convert(self, fallback_name: &str, dark: Option<bool>) -> Theme {
        let find = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| parse_color(self.colors.get(*key)?.as_str()?))
        };
        let dark = dark.or(self.dark).unwrap_or(true);
        let (background, foreground) = if dark {
            (0x1e1e1e, 0xd4d4d4)
        } else {
            (0xffffff, 0x000000)
        };
        let background = find(&["editor.background"]).map_or(background, |(color, _)| color);
        let color = |keys: &[&str]| find(keys).map(|color| blend(color, background));
        let foreground = color(&["editor.foreground", "foreground"]).unwrap_or(foreground);
        let scope = |scopes: &[&str]| self.scope(scopes).map(|color| blend(color, background));
        let syntax = |scopes: &[&str]| scope(scopes).unwrap_or(foreground);

        let property = syntax(&["string.json", "support.type.property-name.json"]);
        let string = "string.quoted.double.json";
        let escape = syntax(&[string, "constant.character.escape.json"]);
        // Some themes only have the accent color, which can be hidden.
        let link = color(&["textLink.foreground", "editorLink.activeForeground"]).or_else(|| {
            color(&["focusBorder"]).filter(|accent| contrast(*accent, background) >= 2.)
        });
        let opaque = |keys: &[&str]| find(keys).map(|(color, _)| color);
        let source = Source {
            background,
            foreground,
            toolbar: color(&[
                "editorGroupHeader.tabsBackground",
                "titleBar.activeBackground",
                "sideBar.background",
            ]),
            popover: color(&[
                "menu.background",
                "editorWidget.background",
                "dropdown.background",
            ]),
            selection: color(&["editor.selectionBackground"]),
            active_line: color(&["editor.lineHighlightBackground"]),
            line_number: color(&["editorLineNumber.foreground"]),
            caret: color(&["editorCursor.foreground"]),
            error: color(&["editorError.foreground", "errorForeground"]),
            link: link.unwrap_or(property),
            search: opaque(&[
                "editor.findMatchBackground",
                "editor.findMatchHighlightBackground",
                "terminal.ansiYellow",
            ])
            .unwrap_or(SEARCH),
            bracket_match: opaque(&["editorBracketMatch.border", "terminal.ansiCyan"])
                .unwrap_or(escape),
            comment: syntax(&["comment.line.double-slash.json"]),
            property,
            string: syntax(&[string]),
            string_escape: escape,
            number: syntax(&["constant.numeric.json"]),
            constant: syntax(&["constant.language.json"]),
            bracket: scope(&["punctuation.definition.dictionary.begin.json"]),
            delimiter: scope(&["punctuation.separator.dictionary.pair.json"]),
        };
        Theme::custom(self.name.as_deref().unwrap_or(fallback_name), source)
    }
}

/// For themes which do not color search matches.
const SEARCH: Rgb = 0xd0a030;

fn parse_xml(text: &str) -> Option<Document<'_>> {
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    Document::parse_with_options(text, options).ok()
}

fn elements<'a, 'input>(node: Node<'a, 'input>) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children().filter(Node::is_element)
}

fn parse_plist(text: &str) -> Option<Value> {
    fn convert(node: Node) -> Value {
        match node.tag_name().name() {
            "dict" => {
                let mut entries = elements(node);
                let mut map = Map::new();
                while let (Some(key), Some(value)) = (entries.next(), entries.next()) {
                    map.insert(key.text().unwrap_or_default().to_owned(), convert(value));
                }
                map.into()
            }
            "array" => elements(node).map(convert).collect(),
            _ => node.text().unwrap_or_default().into(),
        }
    }
    let document = parse_xml(text)?;
    let root = elements(document.root_element()).next()?;
    Some(convert(root)).filter(Value::is_object)
}

/// An editor color scheme of a JetBrains IDE.
fn jetbrains(text: &str, fallback_name: &str) -> Option<Theme> {
    let document = parse_xml(text)?;
    let scheme = document.root_element();
    if !scheme.has_tag_name("scheme") {
        return None;
    }
    let options = |section: &str| -> HashMap<&str, Node> {
        elements(scheme)
            .filter(|node| node.has_tag_name(section))
            .flat_map(elements)
            .filter_map(|node| Some((node.attribute("name")?, node)))
            .collect()
    };
    let (colors, attributes) = (options("colors"), options("attributes"));
    // Leading zeros are left out.
    let parse = |value: &str| {
        let color = parse_color(&format!("{:0>6}", value.trim().trim_start_matches('#')))?;
        (!value.trim().is_empty()).then_some(color.0)
    };
    // The outer option is empty when the scheme does not define the attribute,
    // and the inner one when it leaves out this color.
    let attribute = |names: &[&str], color: &str| -> Option<Option<Rgb>> {
        names.iter().find_map(|name| {
            let mut node = *attributes.get(name)?;
            for _ in 0..8 {
                if let Some(value) = elements(node).find(|node| node.has_tag_name("value")) {
                    return Some(
                        elements(value)
                            .find(|option| option.attribute("name") == Some(color))
                            .and_then(|option| parse(option.attribute("value")?)),
                    );
                }
                node = *attributes.get(node.attribute("baseAttributes")?)?;
            }
            None
        })
    };
    let text_color = |color| attribute(&["TEXT"], color).flatten();
    let parent = scheme.attribute("parent_scheme").unwrap_or_default();
    let dark = match (text_color("BACKGROUND"), text_color("FOREGROUND")) {
        (Some(background), Some(foreground)) => {
            Theme::custom("", Source::plain(background, foreground)).dark
        }
        _ => ["dark", "darcula"]
            .iter()
            .any(|name| parent.to_lowercase().contains(name)),
    };
    // What the parent schemes, Darcula and Default, define.
    let [
        background,
        foreground,
        comment,
        property,
        string,
        escape,
        number,
        constant,
    ] = if dark {
        [
            0x2b2b2b, 0xa9b7c6, 0x808080, 0x9876aa, 0x6a8759, 0xcc7832, 0x6897bb, 0xcc7832,
        ]
    } else {
        [
            0xffffff, 0x080808, 0x8c8c8c, 0x871094, 0x067d17, 0x0037a6, 0x1750eb, 0x0033b3,
        ]
    };
    let foreground = text_color("FOREGROUND").unwrap_or(foreground);
    let syntax = |names: &[&str], default| {
        attribute(names, "FOREGROUND").map_or(default, |color| color.unwrap_or(foreground))
    };
    let color = |name: &str| parse(colors.get(name)?.attribute("value")?);
    let property = syntax(&["JSON.PROPERTY_KEY", "DEFAULT_INSTANCE_FIELD"], property);
    let string_escape = syntax(
        &["JSON.VALID_ESCAPE", "DEFAULT_VALID_STRING_ESCAPE"],
        escape,
    );
    let source = Source {
        toolbar: color("GUTTER_BACKGROUND"),
        selection: color("SELECTION_BACKGROUND"),
        active_line: color("CARET_ROW_COLOR"),
        line_number: color("LINE_NUMBERS_COLOR"),
        caret: color("CARET_COLOR"),
        error: attribute(&["ERRORS_ATTRIBUTES"], "EFFECT_COLOR").flatten(),
        link: attribute(&["CTRL_CLICKABLE", "HYPERLINK_ATTRIBUTES"], "FOREGROUND")
            .flatten()
            .unwrap_or(if dark { 0x589df6 } else { 0x006dcc }),
        search: attribute(&["TEXT_SEARCH_RESULT_ATTRIBUTES"], "BACKGROUND")
            .flatten()
            .unwrap_or(SEARCH),
        bracket_match: attribute(&["MATCHED_BRACE_ATTRIBUTES"], "FOREGROUND")
            .flatten()
            .unwrap_or(string_escape),
        comment: syntax(&["JSON.LINE_COMMENT", "DEFAULT_LINE_COMMENT"], comment),
        property,
        string: syntax(&["JSON.STRING", "DEFAULT_STRING"], string),
        string_escape,
        number: syntax(&["JSON.NUMBER", "DEFAULT_NUMBER"], number),
        constant: syntax(&["JSON.KEYWORD", "DEFAULT_KEYWORD"], constant),
        bracket: attribute(&["JSON.BRACES", "DEFAULT_BRACES"], "FOREGROUND").flatten(),
        delimiter: attribute(&["JSON.COMMA", "DEFAULT_COMMA"], "FOREGROUND").flatten(),
        ..Source::plain(text_color("BACKGROUND").unwrap_or(background), foreground)
    };
    let name = scheme.attribute("name").unwrap_or(fallback_name);
    // The prefix marks a changed copy of a scheme.
    Some(Theme::custom(
        name.strip_prefix("_@user_").unwrap_or(name),
        source,
    ))
}

/// The themes of a Zed theme family.
fn zed(family: &Value) -> Vec<Theme> {
    let themes = family["themes"].as_array().into_iter().flatten();
    themes
        .filter_map(|theme| {
            let style = &theme["style"];
            let syntax = &style["syntax"];
            let find = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| parse_color(style[*key].as_str()?))
            };
            let background = find(&["editor.background", "background"])?.0;
            let color = |keys: &[&str]| find(keys).map(|color| blend(color, background));
            let foreground = color(&["editor.foreground", "text"])?;
            let token = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| parse_color(syntax[*key]["color"].as_str()?))
                    .map(|color| blend(color, background))
            };
            let player = |key: &str| {
                parse_color(style["players"][0][key].as_str()?)
                    .map(|color| blend(color, background))
            };
            let property = token(&["property"]).unwrap_or(foreground);
            let string = token(&["string"]).unwrap_or(foreground);
            let string_escape = token(&["string.escape"]).unwrap_or(string);
            let source = Source {
                toolbar: color(&["title_bar.background", "tab_bar.background"]),
                popover: color(&["elevated_surface.background"]),
                selection: player("selection"),
                active_line: color(&["editor.active_line.background"]),
                line_number: color(&["editor.line_number"]),
                caret: player("cursor"),
                error: color(&["error"]),
                link: color(&["link_text.hover", "text.accent"]).unwrap_or(property),
                search: find(&["search.match_background", "terminal.ansi.yellow"])
                    .map_or(SEARCH, |(color, _)| color),
                bracket_match: string_escape,
                comment: token(&["comment"]).unwrap_or(foreground),
                property,
                string,
                string_escape,
                number: token(&["number"]).unwrap_or(foreground),
                constant: token(&["boolean", "constant"]).unwrap_or(foreground),
                bracket: token(&["punctuation.bracket", "punctuation"]),
                delimiter: token(&["punctuation.delimiter", "punctuation"]),
                ..Source::plain(background, foreground)
            };
            let name = theme["name"].as_str().or(family["name"].as_str())?;
            Some(Theme::custom(name, source))
        })
        .collect()
}

/// A Base16 or Base24 scheme. These files only use the simplest YAML.
fn base16(text: &str, fallback_name: &str) -> Option<Theme> {
    let mut entries = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split(quote).next().unwrap_or_default(),
            _ => value.split(" #").next().unwrap_or_default().trim(),
        };
        entries.insert(key.trim().trim_matches(['"', '\'']).to_lowercase(), value);
    }
    let mut base = [0; 16];
    for (ix, color) in base.iter_mut().enumerate() {
        *color = parse_color(entries.get(&format!("base{ix:02x}"))?)?.0;
    }
    let name = ["name", "scheme"]
        .iter()
        .find_map(|key| entries.get(*key).filter(|name| !name.is_empty()))
        .copied();
    Some(Theme::custom(
        name.unwrap_or(fallback_name),
        Source::base16(base),
    ))
}

/// Resolves a path written in another file.
fn join(file: &str, path: &str) -> String {
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

struct Entry<'a> {
    path: String,
    compressed: bool,
    data: &'a [u8],
}

/// A ZIP file, such as a VS Code extension or a JetBrains plugin.
struct Archive<'a>(Vec<Entry<'a>>);

impl<'a> Archive<'a> {
    fn open(bytes: &'a [u8]) -> Option<Self> {
        let number = |at: usize, size: usize| -> Option<usize> {
            let bytes = bytes.get(at..at + size)?;
            Some(
                bytes
                    .iter()
                    .rev()
                    .fold(0, |number, byte| number << 8 | *byte as usize),
            )
        };
        // The directory is at the end, before an optional comment.
        let end = bytes.windows(4).rposition(|bytes| bytes == b"PK\x05\x06")?;
        let mut at = number(end + 16, 4)?;
        let mut entries = Vec::new();
        for _ in 0..number(end + 10, 2)? {
            if bytes.get(at..at + 4)? != b"PK\x01\x02" {
                return None;
            }
            let path = bytes.get(at + 46..at + 46 + number(at + 28, 2)?)?;
            let header = number(at + 42, 4)?;
            let start = header + 30 + number(header + 26, 2)? + number(header + 28, 2)?;
            entries.push(Entry {
                path: String::from_utf8_lossy(path).replace('\\', "/"),
                compressed: number(at + 10, 2)? != 0,
                data: bytes.get(start..start + number(at + 20, 4)?)?,
            });
            at += 46 + path.len() + number(at + 30, 2)? + number(at + 32, 2)?;
        }
        Some(Self(entries))
    }

    fn read(entry: &Entry) -> Option<Vec<u8>> {
        if entry.compressed {
            miniz_oxide::inflate::decompress_to_vec_with_limit(entry.data, MAX_FILE_SIZE).ok()
        } else {
            Some(entry.data.to_vec())
        }
    }

    fn text(&self, path: &str) -> Option<String> {
        let entry = self
            .0
            .iter()
            .find(|entry| entry.path.eq_ignore_ascii_case(path))?;
        decode(&Self::read(entry)?)
    }

    fn themes(&self) -> Vec<Theme> {
        for manifest in [MANIFEST, "package.json"] {
            let extension = extension_themes(manifest, &|path| self.text(path));
            if !extension.is_empty() {
                return extension;
            }
        }
        self.0
            .iter()
            .flat_map(|entry| {
                let path = entry.path.to_lowercase();
                let themes = match path.rsplit_once('.').map(|(_, extension)| extension) {
                    // The library of a JetBrains plugin.
                    Some("jar") => Self::read(entry).and_then(|bytes| {
                        let library = Archive::open(&bytes)?;
                        // Without looking for more archives inside of it.
                        Some(library.loose_themes())
                    }),
                    _ => Self::loose_theme(entry),
                };
                themes.unwrap_or_default()
            })
            .collect()
    }

    fn loose_themes(&self) -> Vec<Theme> {
        self.0
            .iter()
            .filter_map(Self::loose_theme)
            .flatten()
            .collect()
    }

    fn loose_theme(entry: &Entry) -> Option<Vec<Theme>> {
        let (_, extension) = entry.path.rsplit_once('.')?;
        ["xml", "icls", "json", "tmtheme", "yaml", "yml"]
            .contains(&extension.to_lowercase().as_str())
            .then(|| file_themes(&entry.path, &decode(&Self::read(entry)?)?).ok())?
    }
}

/// The themes which a VS Code extension declares in its manifest.
fn extension_themes(manifest: &str, files: &dyn Fn(&str) -> Option<String>) -> Vec<Theme> {
    let Some(contents) = files(manifest).and_then(|text| parse_json(&text)) else {
        return Vec::new();
    };
    let themes = contents["contributes"]["themes"].as_array();
    themes
        .into_iter()
        .flatten()
        .filter_map(|declaration| {
            let path = join(manifest, declaration["path"].as_str()?);
            let mut theme = TokenTheme::read(&path, &files(&path)?, files, 0)?;
            // A label between percent signs is the key of a translation.
            if let Some(label) = declaration["label"].as_str()
                && !label.starts_with('%')
            {
                theme.name = Some(label.to_owned());
            }
            let dark = declaration["uiTheme"]
                .as_str()
                .map(|base| !matches!(base, "vs" | "hc-light"));
            Some(theme.convert(&title(&path), dark))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::themes::tests::unreadable;

    fn one(file_name: &str, text: &str) -> Theme {
        let mut themes = import(file_name, text.as_bytes()).unwrap();
        assert_eq!(themes.len(), 1, "{file_name}");
        let theme = themes.remove(0);
        assert_eq!(unreadable(&theme), [""; 0], "{file_name}");
        theme
    }

    const VSCODE: &str = r##"// Comment
    {
        "name": "Night // Sky", /* "type": "light", */
        "type": "dark",
        "colors": {
            "editor.background": "#101820",
            "editor.foreground": "#ddeeffff",
            "editor.selectionBackground": "#3080ff80",
        },
        "tokenColors": [
            { "settings": { "foreground": "#ffffff" } },
            { "scope": "comment, punctuation.definition.comment", "settings": { "foreground": "#789" } },
            { "scope": ["string"], "settings": { "foreground": "#a0e0a0" } },
            { "scope": "source.css support.type.property-name", "settings": { "foreground": "#ff0000" } },
            { "scope": "support.type.property-name", "settings": { "foreground": "#80c0ff" } },
            { "scope": ["constant.numeric", "constant"], "settings": { "foreground": "#ffb070" } },
            { "scope": "meta.structure.dictionary.json > constant.language", "settings": { "foreground": "#ff90c0" } },
            { "scope": "constant.numeric - source.json", "settings": { "foreground": "#ff0000" } },
            { "scope": "emphasis", "settings": { "fontStyle": "italic" } },
        ],
    }"##;

    #[test]
    fn vscode_themes() {
        let theme = one("night-color-theme.json", VSCODE);
        assert_eq!(theme.name, "Night // Sky");
        assert!(theme.dark);
        let source = &theme.source;
        assert_eq!(source.background, 0x101820);
        assert_eq!(source.foreground, 0xddeeff);
        // Half transparent
        assert_eq!(source.selection, Some(0x204c90));
        assert_eq!(source.comment, 0x778899);
        assert_eq!(source.string, 0xa0e0a0);
        assert_eq!(source.property, 0x80c0ff);
        assert_eq!(source.number, 0xffb070);
        assert_eq!(source.string_escape, 0xffb070);
        assert_eq!(source.constant, 0xff90c0);
        assert_eq!(source.bracket, None);

        // Without a name, colors or its base theme
        let theme = one(
            "my-color-theme.json",
            r#"{"type":"light","include":"a.json"}"#,
        );
        assert_eq!(theme.name, "My");
        assert!(!theme.dark);
        assert_eq!(theme.source.background, 0xffffff);
        assert_eq!(theme.source.property, 0x0451a5);

        // Without a link color
        let link = |accent: &str| {
            let colors =
                format!(r#"{{"type":"light","include":"","colors":{{"focusBorder":"{accent}"}}}}"#);
            one("a.json", &colors).source.link
        };
        assert_eq!(link("#0060c0"), 0x0060c0);
        assert_eq!(link("#0060c000"), 0x0451a5);
    }

    #[test]
    fn jetbrains_schemes() {
        let theme = one(
            "scheme.icls",
            r#"<scheme name="_@user_Ocean" version="142" parent_scheme="Darcula">
              <colors>
                <option name="CARET_ROW_COLOR" value="1a2a30" />
                <option name="GUTTER_BACKGROUND" value="" />
              </colors>
              <attributes>
                <option name="TEXT"><value>
                  <option name="FOREGROUND" value="d0e0e8" />
                  <option name="BACKGROUND" value="102028" />
                </value></option>
                <option name="DEFAULT_STRING"><value><option name="FOREGROUND" value="80ff" /></value></option>
                <option name="JSON.STRING" baseAttributes="DEFAULT_STRING" />
                <option name="DEFAULT_KEYWORD"><value><option name="FOREGROUND" value="ffa060" /></value></option>
                <option name="JSON.NUMBER"><value /></option>
              </attributes>
            </scheme>"#,
        );
        assert_eq!(theme.name, "Ocean");
        assert!(theme.dark);
        let source = &theme.source;
        assert_eq!(source.background, 0x102028);
        assert_eq!(source.active_line, Some(0x1a2a30));
        assert_eq!(source.toolbar, None);
        assert_eq!(source.string, 0x0080ff);
        assert_eq!(source.constant, 0xffa060);
        // Defined without a color
        assert_eq!(source.number, 0xd0e0e8);
        // From the parent scheme
        assert_eq!(source.property, 0x9876aa);

        let light = one(
            "light.xml",
            r#"<scheme name="Light" parent_scheme="Default"/>"#,
        );
        assert!(!light.dark);
        assert_eq!(light.source.background, 0xffffff);

        let error = import("nord.theme.json", br#"{"name":"Nord","ui":{}}"#).unwrap_err();
        assert!(error.contains(".icls"), "{error}");
    }

    #[test]
    fn zed_theme_families() {
        let family = r##"{"name":"Family","themes":[
            {"name":"One","appearance":"dark","style":{
                "editor.background":"#202430ff","editor.foreground":"#c8d0e0ff",
                "players":[{"cursor":"#80a0ffff","selection":"#80a0ff40"}],
                "syntax":{"property":{"color":"#ff8080ff"},"string":{"color":"#90d090ff"},
                    "boolean":{"color":"#e0b070ff"},"number":{"color":null}}}},
            {"name":"Two","appearance":"light","style":{"background":"#ffffffff","text":"#101010ff"}}
        ]}"##;
        let themes = import("family.json", family.as_bytes()).unwrap();
        assert_eq!(themes.len(), 2);
        assert!(themes[0].dark && !themes[1].dark);
        assert_eq!(themes[0].source.property, 0xff8080);
        assert_eq!(themes[0].source.constant, 0xe0b070);
        assert_eq!(themes[0].source.number, 0xc8d0e0);
        assert_eq!(themes[0].source.caret, Some(0x80a0ff));
        assert_eq!(themes[1].name, "Two");
        assert!(themes.iter().all(|theme| unreadable(theme).is_empty()));
    }

    const TEXTMATE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
        <!DOCTYPE plist PUBLIC "-//Apple Computer//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
        <plist version="1.0"><dict>
          <key>name</key><string>Mate</string>
          <key>settings</key><array>
            <dict><key>settings</key><dict>
              <key>background</key><string>#fdf6e3</string>
              <key>foreground</key><string>#404848</string>
              <key>caret</key><string>#202020</string>
            </dict></dict>
            <dict><key>scope</key><string>string, constant.other</string>
              <key>settings</key><dict><key>foreground</key><string>#207060</string></dict></dict>
          </array>
        </dict></plist>"#;

    #[test]
    fn textmate_themes() {
        let theme = one("mate.tmTheme", TEXTMATE);
        assert_eq!(theme.name, "Mate");
        assert!(!theme.dark);
        assert_eq!(theme.source.background, 0xfdf6e3);
        assert_eq!(theme.source.caret, Some(0x202020));
        assert_eq!(theme.source.string, 0x207060);
        // VS Code uses the color of strings for properties without their own.
        assert_eq!(theme.source.property, 0x207060);
        assert_eq!(theme.source.number, 0x404848);
    }

    #[test]
    fn base16_schemes() {
        let colors: String = (0..16)
            .map(|ix| {
                format!(
                    "  base{ix:02X}: \"#{0:02x}{0:02x}{0:02x}\" # {ix}\n",
                    ix * 32 % 256 + 16
                )
            })
            .collect();
        let theme = one(
            "gray.yaml",
            &format!("system: \"base16\"\nname: \"Gray: 1\"\nvariant: dark\npalette:\n{colors}"),
        );
        assert_eq!(theme.name, "Gray: 1");
        assert!(theme.dark);
        let old = colors.replace("  base", "base").replace('#', "");
        let theme = one("gray.yaml", &format!("scheme: Old Gray\n{old}"));
        assert_eq!(theme.name, "Old Gray");
        assert_eq!(theme.source.foreground, 0xb0b0b0);
        assert_eq!(one("old-gray.yaml", &old).name, "Old Gray");
    }

    /// A ZIP file with one compressed entry, and the others stored.
    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let (mut bytes, mut directory) = (Vec::new(), Vec::new());
        for (ix, (path, contents)) in files.iter().enumerate() {
            let compressed = ix == 0;
            let data = if compressed {
                miniz_oxide::deflate::compress_to_vec(contents, 6)
            } else {
                contents.to_vec()
            };
            let mut header = vec![20, 0, 0, 0, compressed as u8 * 8, 0];
            header.extend([0; 8]);
            header.extend((data.len() as u32).to_le_bytes());
            header.extend((contents.len() as u32).to_le_bytes());
            header.extend((path.len() as u16).to_le_bytes());
            header.extend([0; 2]);
            directory.extend(b"PK\x01\x02\x14\x00");
            directory.extend(&header);
            directory.extend([0; 10]);
            directory.extend((bytes.len() as u32).to_le_bytes());
            directory.extend(path.as_bytes());
            bytes.extend(b"PK\x03\x04");
            bytes.extend(&header);
            bytes.extend(path.as_bytes());
            bytes.extend(data);
        }
        let start = bytes.len() as u32;
        bytes.extend(&directory);
        bytes.extend(b"PK\x05\x06\0\0\0\0");
        bytes.extend([files.len() as u8, 0, files.len() as u8, 0]);
        bytes.extend((directory.len() as u32).to_le_bytes());
        bytes.extend(start.to_le_bytes());
        bytes.extend(b"\x07\0comment");
        bytes
    }

    #[test]
    fn archives() {
        let manifest = br#"{"contributes":{"themes":[
            {"label":"Dark Sky","uiTheme":"vs-dark","path":"./themes/child.json"},
            {"label":"%mate%","uiTheme":"vs","path":"./themes/mate.json"},
            {"label":"Missing","uiTheme":"vs","path":"./themes/missing.json"}]}}"#;
        let child = br##"{"include":"../base/sky.json","colors":{"editor.background":"#000010"}}"##;
        let files: [(&str, &[u8]); 5] = [
            ("extension/package.json", manifest),
            ("extension/themes/child.json", child),
            ("extension/base/sky.json", VSCODE.as_bytes()),
            (
                "extension/themes/mate.json",
                br#"{"name":"Mate","tokenColors":"./mate.tmTheme"}"#,
            ),
            ("extension/themes/mate.tmTheme", TEXTMATE.as_bytes()),
        ];
        let themes = import("sky.vsix", &zip(&files)).unwrap();
        let mut loaded: HashMap<_, _> = files
            .iter()
            .map(|(path, contents)| (path.to_string(), decode(contents).unwrap()))
            .collect();
        // A file which could not be loaded
        loaded.insert("extension/themes/missing.json".into(), String::new());
        assert_eq!(import_extension(&loaded), themes);
        let names: Vec<_> = themes.iter().map(|theme| &*theme.name).collect();
        assert_eq!(names, ["Dark Sky", "Mate"]);
        assert_eq!(themes[0].source.background, 0x000010);
        assert_eq!(themes[0].source.string, 0xa0e0a0);
        assert_eq!(themes[1].source.background, 0xfdf6e3);

        let scheme = br#"<scheme name="Plugin" parent_scheme="Darcula"/>"#;
        let library = zip(&[
            ("META-INF/plugin.xml", b"<idea-plugin/>"),
            ("plugin.theme.json", br#"{"ui":{}}"#),
            ("themes/plugin.xml", scheme),
            ("themes/copy.xml", scheme),
        ]);
        assert_eq!(import("plugin.jar", &library).unwrap()[0].name, "Plugin");
        let plugin = zip(&[("plugin/lib/plugin.jar", &library)]);
        assert_eq!(import("plugin.zip", &plugin).unwrap().len(), 1);
        // Without its comment, the archive is still complete.
        for end in 0..plugin.len() - 9 {
            assert!(import("cut.zip", &plugin[..end]).is_err());
        }
    }

    #[test]
    fn other_files_are_rejected() {
        for (name, contents) in [
            ("empty.json", ""),
            ("data.json", r#"{"name":"data","colors":[1]}"#),
            ("list.json", "[1, 2]"),
            ("themes.json", r#"{"themes":[1,{"name":"x"}]}"#),
            ("page.xml", "<html/>"),
            ("list.tmTheme", "<plist><array/></plist>"),
            ("notes.yaml", "base00: red\n# text"),
            ("quote.yaml", "a: \"\nb: '"),
        ] {
            assert!(import(name, contents.as_bytes()).is_err(), "{name}");
        }
        assert!(import("image.png", &[0x89, b'P', 0xff]).is_err());
        assert!(import("empty.zip", b"PK").is_err());
    }
}
