//! Turns positions in the bundled code into positions in the developer's files.

use app_bundle::{Bundle, SERVER_MAP};
use oxc_sourcemap::OwnedSourceMap;

pub struct Positions {
    map: Option<OwnedSourceMap>,
}

impl Positions {
    pub fn new(bundle: &Bundle) -> Self {
        let text = bundle.get(SERVER_MAP).ok().flatten();
        let text = text
            .as_deref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok());
        Self {
            map: text.and_then(|text| OwnedSourceMap::from_json_string(text).ok()),
        }
    }

    /// Replaces each `app:///server/app.js:12:34` by `endpoints/a.ts:5:6`.
    pub fn translate(&self, text: &str) -> String {
        // Our own code around the app's is of no use to the developer.
        // Functions without a name have no brackets around their position.
        let ours =
            |line: &&str| !line.contains("(host:setup:") && !line.contains(" at host:setup:");
        let text = text.lines().filter(ours).collect::<Vec<_>>().join("\n");
        let Some(map) = &self.map else {
            return text;
        };
        let table = map.generate_lookup_table();
        let mut parts = text.split(engine::APP_URL);
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            let place = position(part).and_then(|(line, column, rest)| {
                let token = map.lookup_source_view_token(&table, line - 1, column - 1)?;
                let file = token.get_source()?.trim_start_matches("../");
                let (line, column) = (token.get_src_line() + 1, token.get_src_col() + 1);
                Some((format!("{file}:{line}:{column}"), rest))
            });
            let (place, rest) = place.unwrap_or_else(|| (engine::APP_URL.into(), part));
            out += &place;
            out += rest;
        }
        // Code that the build added, such as the test library.
        let ours =
            |line: &&str| !(line.trim_start().starts_with("at ") && line.contains(engine::APP_URL));
        out.lines().filter(ours).collect::<Vec<_>>().join("\n")
    }
}

/// `:12:34)` is line 12, column 34, and the rest.
fn position(text: &str) -> Option<(u32, u32, &str)> {
    fn number(text: &str) -> Option<(u32, &str)> {
        let text = text.strip_prefix(':')?;
        let end = text.find(|c: char| !c.is_ascii_digit());
        let (digits, rest) = text.split_at(end.unwrap_or(text.len()));
        let number = digits.parse().ok().filter(|number| *number > 0)?;
        Some((number, rest))
    }
    let (line, rest) = number(text)?;
    let (column, rest) = number(rest)?;
    Some((line, column, rest))
}
