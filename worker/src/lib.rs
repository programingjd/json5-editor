use serde::Deserialize;
use tree_sitter::{InputEdit, Point};
use wasm_bindgen::prelude::*;

#[path = "../../apps/editor/src/json5_format.rs"]
mod json5_format;
#[path = "../../apps/editor/src/json5_repair.rs"]
mod json5_repair;
mod json_conversion;
mod parser;
mod stream_preview;
#[path = "../../apps/editor/src/syntax_data.rs"]
mod syntax_data;
// Tested here because the editor crate only builds for WASM.
#[cfg(test)]
#[path = "../../apps/editor/src/theme_import.rs"]
#[allow(dead_code)]
mod theme_import;
#[cfg(test)]
#[path = "../../apps/editor/src/themes.rs"]
#[allow(dead_code)]
mod themes;

#[derive(Deserialize)]
struct Edit {
    start: usize,
    old_end: usize,
    replacement: String,
    start_row: usize,
    start_column: usize,
    old_end_row: usize,
    old_end_column: usize,
    new_end_row: usize,
    new_end_column: usize,
}

/// Lives exclusively in the dedicated worker, with no GPUI/DOM dependencies.
#[wasm_bindgen]
pub struct DocumentProcessor {
    source: json5_format::SourceProjection,
    parser: parser::DocumentParser,
    incoming: String,
    preview: stream_preview::StreamPreview,
}

#[wasm_bindgen]
impl DocumentProcessor {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<DocumentProcessor, JsValue> {
        Ok(Self {
            source: json5_format::SourceProjection::new("", 2),
            parser: parser::DocumentParser::new().map_err(|error| JsValue::from_str(&error))?,
            incoming: String::new(),
            preview: stream_preview::StreamPreview::default(),
        })
    }

    pub fn open(&mut self, contents: &str) -> SyntaxResult {
        self.source = json5_format::SourceProjection::new(contents, 2);
        self.parser.reset();
        self.parser.analyze(self.source.view())
    }

    pub fn open_bytes(&mut self, bytes: Vec<u8>) -> SyntaxResult {
        let mut contents = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        };
        if contents.starts_with('\u{FEFF}') {
            // Match `new TextDecoder()` default (ignoreBOM: false) for file reads.
            contents.drain(..'\u{FEFF}'.len_utf8());
        }
        self.source = json5_format::SourceProjection::new_owned(contents, 2);
        self.parser.reset();
        self.parser.analyze(self.source.view())
    }

    pub fn view(&self) -> String {
        self.source.view().to_owned()
    }

    pub fn view_bytes(&self) -> Vec<u8> {
        self.source.view().as_bytes().to_vec()
    }

    /// Accumulate original UTF-8 once, without parsing an incomplete response.
    pub fn push_stream(&mut self, chunk: &str) -> String {
        self.incoming.push_str(chunk);
        self.preview.push(chunk)
    }

    pub fn stream_bytes(&self) -> usize {
        self.incoming.len()
    }

    pub fn finish_stream(&mut self) -> SyntaxResult {
        let source = std::mem::take(&mut self.incoming);
        self.source = json5_format::SourceProjection::new_owned(source, 2);
        self.parser.reset();
        self.parser.analyze(self.source.view())
    }

    pub fn apply_edits(&mut self, edits: &str) -> Result<SyntaxResult, JsValue> {
        let edits: Vec<Edit> =
            serde_json::from_str(edits).map_err(|error| JsValue::from_str(&error.to_string()))?;
        for edit in edits {
            let view = self.source.view();
            if edit.start > edit.old_end
                || edit.old_end > view.len()
                || !view.is_char_boundary(edit.start)
                || !view.is_char_boundary(edit.old_end)
            {
                return Err(JsValue::from_str(
                    "Document worker received an invalid edit range",
                ));
            }
            self.parser.edit(&InputEdit {
                start_byte: edit.start,
                old_end_byte: edit.old_end,
                new_end_byte: edit.start + edit.replacement.len(),
                start_position: Point::new(edit.start_row, edit.start_column),
                old_end_position: Point::new(edit.old_end_row, edit.old_end_column),
                new_end_position: Point::new(edit.new_end_row, edit.new_end_column),
            });
            self.source
                .apply_edit_owned(edit.start..edit.old_end, edit.replacement);
        }
        Ok(self.parser.analyze(self.source.view()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_edit_bytes(
        &mut self,
        start: usize,
        old_end: usize,
        replacement_bytes: Vec<u8>,
        start_row: usize,
        start_column: usize,
        old_end_row: usize,
        old_end_column: usize,
        new_end_row: usize,
        new_end_column: usize,
    ) -> Result<(), JsValue> {
        let view = self.source.view();
        if start > old_end
            || old_end > view.len()
            || !view.is_char_boundary(start)
            || !view.is_char_boundary(old_end)
        {
            return Err(JsValue::from_str(
                "Document worker received an invalid edit range",
            ));
        }
        let replacement = decode_utf8(replacement_bytes);
        self.parser.edit(&InputEdit {
            start_byte: start,
            old_end_byte: old_end,
            new_end_byte: start + replacement.len(),
            start_position: Point::new(start_row, start_column),
            old_end_position: Point::new(old_end_row, old_end_column),
            new_end_position: Point::new(new_end_row, new_end_column),
        });
        self.source.apply_edit_owned(start..old_end, replacement);
        Ok(())
    }

    pub fn analyze(&mut self) -> SyntaxResult {
        self.parser.analyze(self.source.view())
    }

    pub fn save(&self, remove_indentation: bool) -> String {
        json5_format::format_for_save(self.source.source(), remove_indentation)
    }

    pub fn save_formatted(&self, formatting: &str) -> Result<String, JsValue> {
        match formatting {
            "keep" => Ok(self.save(false)),
            "minimize" => Ok(self.save(true)),
            "indent" => Ok(json5_format::auto_indent(self.source.source(), 2)),
            _ => Err(JsValue::from_str("Unknown save formatting option")),
        }
    }

    pub fn convert_to_json(&mut self, compact: bool) -> Result<String, JsValue> {
        self.parser
            .convert_to_json(self.source.source(), self.source.view(), compact)
            .map_err(|error| JsValue::from_str(&error))
    }

    /// Single-call save / HTTP-send preparation that avoids redundant WASM->JS copies
    /// and JS `JSON.parse` validation on large payloads.
    pub fn prepare_save(
        &mut self,
        formatting: &str,
        convert_to_json: bool,
    ) -> Result<String, JsValue> {
        let source = self.source.source();
        if convert_to_json {
            match formatting {
                "keep" => {
                    // Already-valid strict JSON needs no syntax conversion; preserve verbatim.
                    if json_conversion::is_strict_json(source) {
                        Ok(source.to_owned())
                    } else {
                        self.parser
                            .convert_to_json(source, self.source.view(), false)
                            .map_err(|error| JsValue::from_str(&error))
                    }
                }
                "minimize" | "minimize-json" => self
                    .parser
                    .convert_to_json(source, self.source.view(), true)
                    .map_err(|error| JsValue::from_str(&error)),
                "indent" => self
                    .parser
                    .convert_to_json(source, self.source.view(), false)
                    .map_err(|error| JsValue::from_str(&error)),
                _ => Err(JsValue::from_str("Unknown save formatting option")),
            }
        } else {
            match formatting {
                "keep" => Ok(source.to_owned()),
                "minimize" => Ok(json5_format::compact(source)),
                "indent" => Ok(json5_format::auto_indent(source, 2)),
                "minimize-json" => {
                    if json_conversion::is_strict_json(source) {
                        Ok(json5_format::compact(source))
                    } else {
                        Ok(source.to_owned())
                    }
                }
                _ => Err(JsValue::from_str("Unknown save formatting option")),
            }
        }
    }
}

#[wasm_bindgen]
pub struct SyntaxResult {
    pub(crate) highlights: Vec<u32>,
    pub(crate) folds: Vec<u32>,
    pub(crate) brackets: Vec<u32>,
    pub(crate) diagnostics: String,
}

#[wasm_bindgen]
impl SyntaxResult {
    pub fn highlights(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.highlights)
    }
    pub fn folds(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.folds)
    }
    pub fn brackets(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.brackets)
    }
    pub fn diagnostics(&mut self) -> String {
        std::mem::take(&mut self.diagnostics)
    }
}

#[wasm_bindgen]
pub struct TransformResult {
    changed: bool,
    content_bytes: Vec<u8>,
    has_selection: bool,
    selection_start: usize,
    selection_end: usize,
    match_count: usize,
}

#[wasm_bindgen]
impl TransformResult {
    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn content_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.content_bytes)
    }

    pub fn has_selection(&self) -> bool {
        self.has_selection
    }

    pub fn selection_start(&self) -> usize {
        self.selection_start
    }

    pub fn selection_end(&self) -> usize {
        self.selection_end
    }

    pub fn match_count(&self) -> usize {
        self.match_count
    }
}

fn decode_utf8(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }
}

#[wasm_bindgen]
pub fn transform_repair(bytes: Vec<u8>) -> TransformResult {
    let source = decode_utf8(bytes);
    let repaired = json5_repair::repair(&source);
    if repaired == source {
        TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start: 0,
            selection_end: 0,
            match_count: 0,
        }
    } else {
        TransformResult {
            changed: true,
            content_bytes: repaired.into_bytes(),
            has_selection: false,
            selection_start: 0,
            selection_end: 0,
            match_count: 0,
        }
    }
}

#[wasm_bindgen]
pub fn transform_indent(
    bytes: Vec<u8>,
    width: usize,
    selection_start: usize,
    selection_end: usize,
) -> TransformResult {
    let source = decode_utf8(bytes);
    let start = selection_start.min(source.len());
    let end = selection_end.min(source.len()).max(start);
    if json5_format::is_already_indented(&source, width) {
        return TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start: start,
            selection_end: end,
            match_count: 0,
        };
    }
    let (formatted, mapped) =
        json5_format::auto_indent_with_selection(&source, width, start..end);
    if formatted == source {
        TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start: mapped.start,
            selection_end: mapped.end,
            match_count: 0,
        }
    } else {
        TransformResult {
            changed: true,
            content_bytes: formatted.into_bytes(),
            has_selection: true,
            selection_start: mapped.start,
            selection_end: mapped.end,
            match_count: 0,
        }
    }
}

#[wasm_bindgen]
pub fn transform_convert_to_json(
    bytes: Vec<u8>,
    selection_start: usize,
    selection_end: usize,
) -> Result<TransformResult, JsValue> {
    let source = decode_utf8(bytes);
    if parser::is_blank(&source) {
        if source.is_empty() {
            return Ok(TransformResult {
                changed: false,
                content_bytes: Vec::new(),
                has_selection: false,
                selection_start: 0,
                selection_end: 0,
                match_count: 0,
            });
        }
        return Ok(TransformResult {
            changed: true,
            content_bytes: Vec::new(),
            has_selection: true,
            selection_start: 0,
            selection_end: 0,
            match_count: 0,
        });
    }
    if json5_format::is_already_indented(&source, 2)
        && json_conversion::is_strict_json_canonical_escapes(&source)
    {
        return Ok(TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start,
            selection_end,
            match_count: 0,
        });
    }
    let content = match json_conversion::try_convert_fast(&source, false) {
        Some(result) => result.map_err(|error| JsValue::from_str(&error))?,
        None => {
            let mut parser =
                parser::DocumentParser::new().map_err(|error| JsValue::from_str(&error))?;
            parser
                .convert_to_json(&source, &source, false)
                .map_err(|error| JsValue::from_str(&error))?
        }
    };
    if content == source {
        return Ok(TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start,
            selection_end,
            match_count: 0,
        });
    }
    let start = selection_start.min(source.len());
    let end = selection_end.min(source.len()).max(start);
    let mapped = json5_format::map_json5_to_json_selection(&source, &content, start..end);
    Ok(TransformResult {
        changed: true,
        content_bytes: content.into_bytes(),
        has_selection: true,
        selection_start: mapped.start,
        selection_end: mapped.end,
        match_count: 0,
    })
}

fn preserve_match_case(matched: &str, replacement: String) -> String {
    let mut letters = matched
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase());
    let Some(first) = letters.next() else {
        return replacement;
    };
    if first.is_lowercase() && letters.clone().all(char::is_lowercase) {
        replacement.to_lowercase()
    } else if first.is_uppercase() && letters.clone().all(char::is_uppercase) {
        replacement.to_uppercase()
    } else if first.is_uppercase() && letters.all(char::is_lowercase) {
        let lower = replacement.to_lowercase();
        let Some((offset, letter)) = lower.char_indices().find(|(_, c)| c.is_lowercase()) else {
            return lower;
        };
        format!(
            "{}{}{}",
            &lower[..offset],
            letter.to_uppercase(),
            &lower[offset + letter.len_utf8()..]
        )
    } else {
        replacement
    }
}

#[wasm_bindgen]
pub fn transform_replace_all(
    bytes: Vec<u8>,
    query: &str,
    replacement: &str,
    case_insensitive: bool,
    regex_mode: bool,
    preserve_case: bool,
) -> Result<TransformResult, JsValue> {
    if query.is_empty() {
        return Ok(TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start: 0,
            selection_end: 0,
            match_count: 0,
        });
    }
    let source = decode_utf8(bytes);
    let mut output = String::with_capacity(source.len());
    let mut last = 0usize;
    let mut match_count = 0usize;

    if regex_mode {
        let re = regex::RegexBuilder::new(query)
            .case_insensitive(case_insensitive)
            .multi_line(true)
            .build()
            .map_err(|error| JsValue::from_str(&error.to_string()))?;
        let mut expanded = String::new();
        for captures in re.captures_iter(&source) {
            let Some(matched) = captures.get(0) else {
                continue;
            };
            output.push_str(&source[last..matched.start()]);
            expanded.clear();
            captures.expand(replacement, &mut expanded);
            if preserve_case {
                let cased = preserve_match_case(matched.as_str(), std::mem::take(&mut expanded));
                output.push_str(&cased);
            } else {
                output.push_str(&expanded);
            }
            last = matched.end();
            match_count += 1;
        }
    } else {
        let matcher = aho_corasick::AhoCorasickBuilder::new()
            .ascii_case_insensitive(case_insensitive)
            .build([query])
            .map_err(|error| JsValue::from_str(&error.to_string()))?;
        for matched in matcher.find_iter(&source) {
            output.push_str(&source[last..matched.start()]);
            if preserve_case {
                let cased = preserve_match_case(
                    &source[matched.start()..matched.end()],
                    replacement.to_owned(),
                );
                output.push_str(&cased);
            } else {
                output.push_str(replacement);
            }
            last = matched.end();
            match_count += 1;
        }
    }

    if match_count == 0 {
        return Ok(TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start: 0,
            selection_end: 0,
            match_count: 0,
        });
    }
    output.push_str(&source[last..]);
    if output == source {
        return Ok(TransformResult {
            changed: false,
            content_bytes: Vec::new(),
            has_selection: false,
            selection_start: 0,
            selection_end: 0,
            match_count,
        });
    }
    Ok(TransformResult {
        changed: true,
        content_bytes: output.into_bytes(),
        has_selection: false,
        selection_start: 0,
        selection_end: 0,
        match_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_analyzer_matches_tree_sitter_across_valid_and_invalid_json5() {
        let valid_cases = [
            "{}",
            "[]",
            "{\n  \"a\": 1,\n  \"b\": [true, false, null, -0.5, .5, 1., 1e+2, 0xDeCaf, +Infinity, -NaN,]\n}",
            "{\n  // line comment\n  unquoted_key: 'single\\n\\t\\u0062\\x41',\n  /* block\n     comment */\n  nested: [\n    {\"x\": \"a\\\nb\"}\n  ],\n}",
            "[{\"a\":\n1}\n]",
            "\u{FEFF}{\"bom\": \"éà€\"}",
        ];
        let mut dp = parser::DocumentParser::new().unwrap();
        for sample in valid_cases {
            dp.reset();
            let fast = dp.analyze(sample);
            dp.reset();
            let ts = dp.analyze_with_tree_sitter(sample);
            assert_eq!(fast.diagnostics, "[]", "expected valid on {sample:?}");
            assert_eq!(fast.diagnostics, ts.diagnostics, "diagnostics on {sample:?}");
            assert_eq!(fast.folds, ts.folds, "folds on {sample:?}");
            assert_eq!(fast.brackets, ts.brackets, "brackets on {sample:?}");
            assert_eq!(fast.highlights, ts.highlights, "highlights on {sample:?}");
        }

        let invalid_cases = [
            "{a: }",
            "{a: '\\q'}",
            "{a: 1} trailing",
            "{a: [1, 2}",
            "// only comment\n",
            "{'é': 'a\\n', bad: '\\q'}",
            "{\"unclosed\": \"abc",
        ];
        for sample in invalid_cases {
            dp.reset();
            let res = dp.analyze(sample);
            dp.reset();
            let ts = dp.analyze_with_tree_sitter(sample);
            assert_eq!(res.diagnostics, ts.diagnostics, "diagnostics on {sample:?}");
            assert_eq!(res.highlights, ts.highlights, "highlights on {sample:?}");
            let diags: serde_json::Value = serde_json::from_str(&res.diagnostics).unwrap();
            assert!(
                !diags.as_array().unwrap().is_empty(),
                "expected diagnostics on {sample:?}"
            );
        }
    }

    #[test]
    fn fast_json_conversion_matches_tree_sitter_and_strict_json_matches_serde() {
        let valid_cases = [
            "",
            "   \n\t  ",
            "\u{FEFF}  ",
            "{}",
            "[]",
            "true",
            "false",
            "null",
            "0",
            "-0",
            "42",
            "+42",
            ".5",
            "-.5",
            "1.",
            "-1.",
            "1.e5",
            ".5e-2",
            "0xDeCaf",
            "-0x123456789abcdef0123456789abcdef",
            "Infinity",
            "+Infinity",
            "-Infinity",
            "NaN",
            "+NaN",
            "-NaN",
            r#"{"a":1,"b":"hello","c":[true,false,null,{"d":[]}]}"#,
            r#"{unquotedKey: 'single\'quoted'}"#,
            r#"{a: 'double "quote" inside single'}"#,
            r#"{a: 'slash \/'}"#,
            r#"{a: 'v \v'}"#,
            r#"{a: 'hex \x41 \u0062'}"#,
            "{multiline: \"a\\\nb\"}",
            "{nums: [0xdecaf, +Infinity, -NaN, .5, 1., +1, -0, 1e+2, /* trailing */ ]}",
            "{nested: { emptyObj: {}, emptyArr: [], a: 1, // tail\n  },}",
            "{\"crlf\": \"a\\\r\nb\"}",
            "\u{FEFF}{\"bom\": \"éà€\", \"slash\": \"a\\/b\"}",
            r#"{a: 'null \0'}"#,
            "{ true: 1, null: 2, multiline: \"c\\\rd\\\u{2028}e\\\u{2029}f\" }",
            "{ /* unicode key fallback */ naïve: 'ok' }",
        ];
        let mut ts_parser = tree_sitter::Parser::new();
        ts_parser
            .set_language(&tree_sitter_json5_orchard::LANGUAGE.into())
            .unwrap();
        let mut dp = parser::DocumentParser::new().unwrap();

        for (idx, sample) in valid_cases.iter().enumerate() {
            for compact in [false, true] {
                let tree = ts_parser.parse(sample, None).unwrap();
                let expected = json_conversion::convert(&tree, sample, compact);
                let actual = dp.convert_to_json(sample, sample, compact);
                assert_eq!(
                    actual, expected,
                    "convert_to_json(compact={compact}) mismatch on {sample:?}"
                );
                // All cases except the last three intentionally exercise the zero-CST fast path.
                if idx < valid_cases.len() - 3 {
                    assert!(
                        json_conversion::try_convert_fast(sample, compact).is_some(),
                        "expected fast path for {sample:?}"
                    );
                }
            }
            let serde_ok = serde_json::from_str::<serde_json::Value>(sample).is_ok();
            // Note: serde_json accepts some edge cases identically to JSON.parse for RFC 8259.
            if !sample.starts_with('\u{FEFF}') {
                assert_eq!(
                    json_conversion::is_strict_json(sample),
                    serde_ok,
                    "is_strict_json mismatch on {sample:?}"
                );
            }
        }

        let invalid_cases = [
            "{a: }",
            "{a: '\\q'}",
            "{a: '\\01'}",
            "{a: 1} trailing",
            "{a: [1, 2}",
            "// only comment\n",
            "/* unterminated",
            "{\"unclosed\": \"abc",
            "\u{0085}",
            "01",
            "+",
            "-",
            ".",
            "0x",
            "1e",
            "1e+",
            "[1,,2]",
            "{a: 1 b: 2}",
        ];
        for sample in invalid_cases {
            for compact in [false, true] {
                let actual = dp.convert_to_json(sample, sample, compact);
                assert!(
                    actual.is_err(),
                    "expected error for convert_to_json(compact={compact}) on {sample:?}, got {actual:?}"
                );
            }
            assert!(
                !json_conversion::is_strict_json(sample),
                "is_strict_json should reject {sample:?}"
            );
        }

        // Strict JSON edge checks: BOM, trailing comma, \/ canonical escape check.
        assert!(!json_conversion::is_strict_json("\u{FEFF}{}"));
        assert!(!json_conversion::is_strict_json("{\"a\":1,}"));
        assert!(!json_conversion::is_strict_json("[1,]"));
        assert!(json_conversion::is_strict_json("{\"a\":\"x\\/y\"}"));
        assert!(!json_conversion::is_strict_json_canonical_escapes("{\"a\":\"x\\/y\"}"));
        assert!(json_conversion::is_strict_json_canonical_escapes("{\"a\":\"x/y\"}"));
    }
}
