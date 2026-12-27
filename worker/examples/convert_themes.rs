//! Converts VS Code themes for `scripts/generate-themes.mjs`, which passes
//! their ids, names and files as JSON.

use std::io;

#[path = "../../apps/editor/src/theme_import.rs"]
#[allow(dead_code)]
mod theme_import;
#[path = "../../apps/editor/src/themes.rs"]
#[allow(dead_code)]
mod themes;

fn main() {
    let files: Vec<(String, String, String)> =
        serde_json::from_reader(io::stdin()).expect("The input must be valid JSON");
    let themes: Vec<String> = files
        .into_iter()
        .map(|(id, name, file)| {
            let mut themes =
                theme_import::import(&name, file.as_bytes()).expect("The file must be a theme");
            let theme = themes::Theme {
                id: id.into(),
                name: name.into(),
                ..themes.remove(0)
            };
            serde_json::to_string(&theme).expect("Themes are valid JSON")
        })
        .collect();
    println!("[\n{}\n]", themes.join(",\n"));
}
