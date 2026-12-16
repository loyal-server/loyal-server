//! Environment values while developing: the file `.env`, and whether a secret has
//! ended up in what we build.

use std::collections::HashMap;
use std::path::Path;

use app_build::Files;

use crate::runtime::App;

pub const FILE: &str = ".env";
/// The runtime hides the same ones in its log.
const SHORTEST_SECRET: usize = 8;

pub type Values = HashMap<String, String>;

/// Without the file, there are no values.
pub fn read(project: &Path) -> Result<Values, String> {
    match std::fs::read_to_string(project.join(FILE)) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Values::new()),
        Err(error) => Err(format!("{FILE}: {error}")),
    }
}

/// Lines like `NAME=value`. Quotes are needed only for spaces at the ends, `#`
/// after a space, and, as `\n` in double quotes, line breaks.
fn parse(text: &str) -> Result<Values, String> {
    let mut values = Values::new();
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Not the line itself, which can contain a secret.
        let wrong = |problem: &str| format!("{FILE}:{}: {problem}", index + 1);
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (name, value) = line.split_once('=').ok_or(wrong("use NAME=value"))?;
        let name = name.trim();
        let allowed = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if name.is_empty() || !name.chars().all(allowed) {
            return Err(wrong("use NAME=value"));
        }
        let value = read_value(value.trim()).ok_or(wrong("the quotes do not match"))?;
        if values.insert(name.into(), value).is_some() {
            return Err(wrong(&format!("{name} is there twice")));
        }
    }
    Ok(values)
}

/// `None` if a quote is not closed, or something follows it.
fn read_value(text: &str) -> Option<String> {
    let Some(quote) = text.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        let comment = text
            .match_indices('#')
            .find(|(at, _)| text[..*at].ends_with([' ', '\t']) || *at == 0);
        let end = comment.map_or(text.len(), |(at, _)| at);
        return Some(text[..end].trim_end().into());
    };
    let mut value = String::new();
    let mut rest = text[1..].chars();
    loop {
        match rest.next()? {
            c if c == quote => break,
            '\\' if quote == '"' => match rest.next()? {
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                c @ ('"' | '\\' | '$') => value.push(c),
                c => value.extend(['\\', c]),
            },
            c => value.push(c),
        }
    }
    let rest = rest.as_str().trim_start();
    (rest.is_empty() || rest.starts_with('#')).then_some(value)
}

/// Names the first secret whose value is in a file of the app.
pub fn find_leak(app: &App, values: &Values, files: &Files) -> Option<String> {
    let secrets = app.env.iter().filter(|(_, variable)| variable.secret);
    for (name, _) in secrets {
        let own = std::env::var(name).ok();
        for value in own.iter().chain(values.get(name)) {
            if value.len() < SHORTEST_SECRET {
                continue;
            }
            // As it is, or as code writes it.
            let quoted = serde_json::Value::from(value.as_str()).to_string();
            let forms = [value.as_str(), &quoted[1..quoted.len() - 1]];
            for (path, bytes) in files {
                if forms.iter().any(|form| contains(bytes, form.as_bytes())) {
                    return Some(format!(
                        "the value of the secret {name} is in {path}. Do not write it in the code: handlers get it as `env.{name}`"
                    ));
                }
            }
        }
    }
    None
}

fn contains(bytes: &[u8], part: &[u8]) -> bool {
    let first = part[0];
    let mut rest = bytes;
    while let Some(at) = rest.iter().position(|byte| *byte == first) {
        if rest[at..].starts_with(part) {
            return true;
        }
        rest = &rest[at + 1..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_usual_forms() {
        let text = "\u{feff}# comment\r\n\nA=1\r\nexport B = two words # comment\nC=a#b\nD=\" a \\\"b\\\"\\n\\d\" # c\n\
                    E='a \\n # b'\nF=\nG=a=b==\nH= # nothing\n";
        let values = parse(text).unwrap();
        for (name, value) in [
            ("A", "1"),
            ("B", "two words"),
            ("C", "a#b"),
            ("D", " a \"b\"\n\\d"),
            ("E", "a \\n # b"),
            ("F", ""),
            ("G", "a=b=="),
            ("H", ""),
        ] {
            assert_eq!(values[name], value, "{name}");
        }
        for text in [
            "A", "=a", "A B=c", "A=\"b", "A='b' c", "A=\"b\\", "A=1\nA=2",
        ] {
            let error = parse(&format!("\n{text}")).unwrap_err();
            assert!(error.starts_with(".env:"), "{text}: {error}");
        }
        // Errors must not show the value.
        assert!(!parse("KEY=\"secret").unwrap_err().contains("secret"));
    }

    #[test]
    fn finds_parts_of_files() {
        assert!(contains(b"aab", b"ab"));
        assert!(contains(b"ab", b"ab"));
        assert!(!contains(b"aa", b"ab"));
    }
}
