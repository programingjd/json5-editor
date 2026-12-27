//! The bundled and imported themes, and the editor colors derived from what
//! they define. Free of GPUI types, so the processor crate can run the tests
//! natively.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// A `0xRRGGBB` color.
pub(super) type Rgb = u32;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Theme {
    pub(super) id: Cow<'static, str>,
    pub(super) name: Cow<'static, str>,
    pub(super) dark: bool,
    pub(super) source: Source,
}

/// The colors a theme defines. The optional ones are derived from the others
/// when they are missing or do not suit this editor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Source {
    pub(super) background: Rgb,
    pub(super) foreground: Rgb,
    pub(super) toolbar: Option<Rgb>,
    pub(super) popover: Option<Rgb>,
    pub(super) selection: Option<Rgb>,
    pub(super) active_line: Option<Rgb>,
    pub(super) line_number: Option<Rgb>,
    pub(super) caret: Option<Rgb>,
    pub(super) error: Option<Rgb>,
    pub(super) link: Rgb,
    /// Tints the highlight of search matches.
    pub(super) search: Rgb,
    /// Tints the highlight of matching brackets.
    pub(super) bracket_match: Rgb,
    pub(super) comment: Rgb,
    pub(super) property: Rgb,
    pub(super) string: Rgb,
    pub(super) string_escape: Rgb,
    pub(super) number: Rgb,
    pub(super) constant: Rgb,
    pub(super) bracket: Option<Rgb>,
    pub(super) delimiter: Option<Rgb>,
}

/// A few popular themes for each mode, from `scripts/generate-themes.mjs`.
static THEMES: LazyLock<Vec<Theme>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../assets/themes/bundled.json"))
        .expect("Generated themes must be valid JSON")
});

pub(super) fn all() -> &'static [Theme] {
    &THEMES
}

pub(super) fn find(id: &str) -> Option<&'static Theme> {
    THEMES.iter().find(|theme| theme.id == id)
}

const CUSTOM_ID: &str = "custom-";

/// The id of a theme which is not bundled, made from its name and mode.
pub(super) fn custom_id(name: &str, dark: bool) -> Cow<'static, str> {
    // FNV-1a
    let hash = name
        .to_lowercase()
        .bytes()
        .chain([dark as u8])
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ byte as u64).wrapping_mul(0x100000001b3)
        });
    format!("{CUSTOM_ID}{hash:016x}").into()
}

/// Reads the saved custom themes, ignoring anything unexpected.
pub(super) fn parse_custom(json: &str) -> Vec<Theme> {
    let mut themes: Vec<Theme> = serde_json::from_str(json).unwrap_or_default();
    themes.retain(|theme| is_custom(&theme.id) && !theme.id.contains(char::is_whitespace));
    themes
}

pub(super) fn is_custom(id: &str) -> bool {
    id.starts_with(CUSTOM_ID)
}

pub(super) struct Colors {
    pub(super) background: Rgb,
    pub(super) foreground: Rgb,
    pub(super) caret: Rgb,
    pub(super) toolbar: Rgb,
    pub(super) popover: Rgb,
    pub(super) icon: Rgb,
    pub(super) hover: Rgb,
    pub(super) active: Rgb,
    pub(super) border: Rgb,
    pub(super) separator: Rgb,
    pub(super) scrollbar: Rgb,
    pub(super) selection: Rgb,
    pub(super) link: Rgb,
    pub(super) accent: Rgb,
    pub(super) error: Rgb,
    pub(super) search: Rgb,
    pub(super) bracket_foreground: Rgb,
    pub(super) bracket_background: Rgb,
    pub(super) fold_background: Rgb,
    pub(super) line_number: Rgb,
    pub(super) active_line: Rgb,
    pub(super) invisible: Rgb,
    pub(super) comment: Rgb,
    pub(super) property: Rgb,
    pub(super) string: Rgb,
    pub(super) string_escape: Rgb,
    pub(super) number: Rgb,
    pub(super) constant: Rgb,
    pub(super) bracket: Rgb,
    pub(super) delimiter: Rgb,
}

impl Source {
    /// A theme without any colors but these two.
    pub(super) fn plain(background: Rgb, foreground: Rgb) -> Self {
        Self {
            background,
            foreground,
            toolbar: None,
            popover: None,
            selection: None,
            active_line: None,
            line_number: None,
            caret: None,
            error: None,
            link: foreground,
            search: foreground,
            bracket_match: foreground,
            comment: foreground,
            property: foreground,
            string: foreground,
            string_escape: foreground,
            number: foreground,
            constant: foreground,
            bracket: None,
            delimiter: None,
        }
    }

    /// The usual meaning of Base16 colors.
    pub(super) fn base16(base: [Rgb; 16]) -> Self {
        Self {
            toolbar: Some(base[1]),
            selection: Some(base[2]),
            // Some themes use other colors in the slot meant for red.
            error: [base[0x8], base[0xf], base[0x9]]
                .into_iter()
                .find(|color| is_red(*color)),
            link: base[0xd],
            search: base[0xa],
            bracket_match: base[0xc],
            comment: base[3],
            property: base[0xd],
            string: base[0xb],
            string_escape: base[0xc],
            number: base[0x9],
            constant: base[0x9],
            ..Self::plain(base[0], base[5])
        }
    }
}

impl Theme {
    /// A theme of the user. Importing one of the same name and mode again
    /// replaces it, because the id is made from both.
    pub(super) fn custom(name: &str, source: Source) -> Self {
        let words: Vec<&str> = name.split_whitespace().collect();
        let name: String = words.join(" ").chars().take(60).collect();
        let dark = luminance(source.background) < luminance(source.foreground);
        Self {
            id: custom_id(&name, dark),
            name: name.into(),
            dark,
            source,
        }
    }

    pub(super) fn colors(&self) -> Colors {
        let source = &self.source;
        let background = source.background;
        let foreground = readable(source.foreground, background, 5.);
        // Dark surfaces need larger steps than light ones to look as distinct.
        let shade = |dark, light| {
            let amount = if self.dark { dark } else { light };
            mix(background, foreground, amount)
        };
        // A surface must differ from the editor, but not too much for its text.
        let surface = |color: Option<Rgb>, difference: Range<f32>| {
            color.filter(|color| {
                difference.contains(&contrast(background, *color))
                    && contrast(foreground, *color) >= 4.5
            })
        };
        let toolbar = surface(source.toolbar, 1.03..1.5).unwrap_or(shade(0.08, 0.05));
        let popover = surface(source.popover, 1.02..1.5).unwrap_or(shade(0.05, 0.02));
        let border = shade(0.28, 0.2);
        let selection = surface(source.selection, 1.2..f32::MAX)
            .filter(|color| contrast(popover, *color) >= 1.12)
            .unwrap_or_else(|| tint(background, source.link, foreground));
        let bracket_background = tint(background, source.bracket_match, foreground);
        let syntax = |color| readable(color, background, 3.);

        Colors {
            background,
            foreground,
            caret: source.caret.map_or(foreground, syntax),
            toolbar,
            popover,
            icon: mix(toolbar, foreground, 0.8),
            hover: mix(toolbar, foreground, if self.dark { 0.14 } else { 0.08 }),
            active: mix(toolbar, foreground, if self.dark { 0.22 } else { 0.15 }),
            border,
            separator: if self.dark {
                mix(background, 0, 0.15)
            } else {
                border
            },
            scrollbar: shade(0.3, 0.35),
            selection,
            link: readable(source.link, background, 3.5),
            accent: tint(background, source.link, foreground),
            error: readable(source.error.unwrap_or(0xe05555), background, 3.),
            search: tint(background, source.search, foreground),
            bracket_foreground: readable(source.search, bracket_background, 3.5),
            bracket_background,
            fold_background: shade(0.12, 0.07),
            line_number: readable(
                source.line_number.unwrap_or(shade(0.4, 0.45)),
                background,
                1.9,
            ),
            active_line: surface(source.active_line, 1.02..1.4).unwrap_or(shade(0.05, 0.04)),
            invisible: shade(0.18, 0.12),
            comment: readable(source.comment, background, 2.6),
            property: syntax(source.property),
            string: syntax(source.string),
            string_escape: syntax(source.string_escape),
            number: syntax(source.number),
            constant: syntax(source.constant),
            bracket: source.bracket.map_or(foreground, syntax),
            delimiter: source.delimiter.map_or(foreground, syntax),
        }
    }
}

fn channels(color: Rgb) -> [f32; 3] {
    [16, 8, 0].map(|shift| (color >> shift & 0xff) as f32)
}

pub(super) fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let (from, to) = (channels(from), channels(to));
    (0..3).fold(0, |color, ix| {
        color << 8 | (from[ix] + (to[ix] - from[ix]) * amount).round() as Rgb
    })
}

/// WCAG relative luminance.
fn luminance(color: Rgb) -> f32 {
    let [red, green, blue] = channels(color).map(|channel| {
        let channel = channel / 255.;
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

/// WCAG contrast ratio, from 1 to 21.
pub(super) fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Moves a color towards black or white only as far as it needs to be read.
fn readable(color: Rgb, background: Rgb, minimum: f32) -> Rgb {
    let extreme = if contrast(0xffffff, background) > contrast(0, background) {
        0xffffff
    } else {
        0
    };
    (0..20)
        .map(|step| mix(color, extreme, step as f32 / 20.))
        .find(|color| contrast(*color, background) >= minimum)
        .unwrap_or(extreme)
}

/// The strongest highlight of a background which keeps its text readable.
fn tint(background: Rgb, color: Rgb, text: Rgb) -> Rgb {
    // A pale color on a light background would hardly show.
    let color = readable(color, background, 2.);
    [0.4, 0.35, 0.3, 0.25, 0.2, 0.15]
        .into_iter()
        .map(|amount| mix(background, color, amount))
        .find(|color| contrast(*color, text) >= 4.)
        .unwrap_or_else(|| mix(background, color, 0.12))
}

fn is_red(color: Rgb) -> bool {
    let [red, green, blue] = channels(color);
    red > green * 1.35 && red > blue * 1.2
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn bundled_themes_are_unique_and_match_their_mode() {
        let mut ids = HashSet::new();
        for theme in all() {
            assert!(ids.insert(&theme.id), "duplicate {}", theme.id);
            assert!(!is_custom(&theme.id), "{}", theme.id);
            assert!(!theme.name.is_empty(), "{}", theme.id);
            assert_eq!(
                luminance(theme.source.background) < luminance(theme.source.foreground),
                theme.dark,
                "{}",
                theme.id
            );
        }
        assert_eq!(all()[0].id, "nord");
        assert_eq!(find("github-light").map(|theme| theme.dark), Some(false));
        let dark = all().iter().filter(|theme| theme.dark).count();
        assert_eq!(dark * 2, all().len(), "as many for each mode");
        assert!(find("").is_none());
    }

    /// Colors of a theme which are hard to read or to tell apart.
    pub(crate) fn unreadable(theme: &Theme) -> Vec<String> {
        let colors = theme.colors();
        let mut failures = Vec::new();
        let mut check = |name: &str, a: Rgb, b: Rgb, minimum: f32| {
            let ratio = contrast(a, b);
            if ratio < minimum {
                failures.push(format!("{} {name}: {ratio:.2} < {minimum}", theme.name));
            }
        };
        for (name, surface, minimum) in [
            ("background", colors.background, 5.),
            ("toolbar", colors.toolbar, 4.),
            ("popover", colors.popover, 4.),
            ("hover", colors.hover, 3.),
            ("active", colors.active, 2.8),
            ("active line", colors.active_line, 4.),
            ("selection", colors.selection, 3.5),
            ("search", colors.search, 3.5),
            ("accent", colors.accent, 3.5),
            ("fold", colors.fold_background, 3.5),
        ] {
            check(name, colors.foreground, surface, minimum);
        }
        for (name, color, minimum) in [
            ("caret", colors.caret, 3.),
            ("property", colors.property, 3.),
            ("string", colors.string, 3.),
            ("escape", colors.string_escape, 3.),
            ("number", colors.number, 3.),
            ("constant", colors.constant, 3.),
            ("bracket", colors.bracket, 3.),
            ("delimiter", colors.delimiter, 3.),
            ("comment", colors.comment, 2.6),
            ("link", colors.link, 3.5),
            ("error", colors.error, 3.),
            ("line number", colors.line_number, 1.8),
            ("visible selection", colors.selection, 1.1),
            ("visible search", colors.search, 1.1),
            ("visible accent", colors.accent, 1.1),
            ("visible scrollbar", colors.scrollbar, 1.4),
            ("visible border", colors.border, 1.2),
        ] {
            check(name, color, colors.background, minimum);
        }
        check("icon", colors.icon, colors.toolbar, 3.);
        check(
            "matching bracket",
            colors.bracket_foreground,
            colors.bracket_background,
            3.5,
        );
        check("selected menu item", colors.selection, colors.popover, 1.05);
        check("visible hover", colors.hover, colors.toolbar, 1.04);
        check("accent on toolbar", colors.accent, colors.toolbar, 1.12);
        failures
    }

    #[test]
    fn derived_colors_stay_readable() {
        let failures: Vec<String> = all().iter().flat_map(unreadable).collect();
        assert!(
            failures.is_empty(),
            "{} failures:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn custom_themes_are_saved_and_restored() {
        let source = find("nord").unwrap().source.clone();
        let theme = Theme::custom("  My \n theme ", source.clone());
        assert_eq!(theme.name, "My theme");
        assert!(theme.dark && is_custom(&theme.id) && !theme.id.contains(' '));
        assert_eq!(Theme::custom("my theme", source).id, theme.id);

        let json = serde_json::to_string(&[&theme]).unwrap();
        assert_eq!(parse_custom(&json), [theme]);
        assert!(parse_custom("").is_empty());
        assert!(parse_custom("[{\"id\":1}]").is_empty());
        assert!(parse_custom(&json.replace(CUSTOM_ID, "nord ")).is_empty());
    }

    #[test]
    fn authentic_colors_are_kept_when_readable() {
        let nord = find("nord").unwrap().colors();
        assert_eq!(nord.background, 0x2e3440);
        assert_eq!(nord.active_line, 0x3b4252);
        assert_eq!(nord.property, 0x8fbcbb);
        assert_eq!(nord.string, 0xa3be8c);
        assert_eq!(nord.number, 0xb48ead);
        assert_eq!(nord.constant, 0x81a1c1);
        assert_eq!(nord.error, 0xbf616a);
    }
}
