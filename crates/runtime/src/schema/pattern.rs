//! Patterns are written for JavaScript, but run on an engine that no text can
//! make slow. Where the two read a pattern differently, it is rewritten or
//! refused, so that it means the same to everyone who sees the schema.

use regex::{Regex, RegexBuilder};

const SPACE: &str = r"\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";

pub fn compile(pattern: &str) -> Result<Regex, String> {
    let problem = |problem: &str| format!("the pattern {pattern} {problem}");
    let translated = translate(pattern).map_err(|reason| problem(&reason))?;
    let built = RegexBuilder::new(&translated).size_limit(1 << 20).build();
    built.map_err(|error| match error {
        regex::Error::CompiledTooBig(_) => problem("is too large"),
        _ => problem("is not supported"),
    })
}

fn translate(pattern: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = rest.next() {
        match c {
            '\\' => {
                let escaped = rest.next().ok_or("ends with a backslash")?;
                match escaped {
                    'd' => out += "[0-9]",
                    'D' => out += "[^0-9]",
                    'w' => out += "[0-9A-Za-z_]",
                    'W' => out += "[^0-9A-Za-z_]",
                    's' => out += &format!("[{SPACE}]"),
                    'S' => out += &format!("[^{SPACE}]"),
                    'b' if !in_class => out += r"(?-u:\b)",
                    'n' | 'r' | 't' | 'f' | 'v' | 'x' | 'u' => out.extend(['\\', escaped]),
                    c if c.is_ascii_punctuation() => out.extend(['\\', c]),
                    c => return Err(format!("uses \\{c}, which is not supported")),
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                if rest.next_if_eq(&'^').is_some() {
                    out.push('^');
                }
                // Empty in JavaScript, but elsewhere the start of a longer list.
                if rest.peek() == Some(&']') {
                    return Err("has an empty list of characters".into());
                }
            }
            ']' if in_class => {
                in_class = false;
                out.push(']');
            }
            '-' if in_class && rest.peek() == Some(&'-') => {
                return Err("uses \"--\" in a list of characters. Write \"\\-\" instead".into());
            }
            // These have a meaning here that JavaScript does not know.
            '[' | '&' | '~' if in_class => out.extend(['\\', c]),
            '.' if !in_class => out += r"[^\n\r\u{2028}\u{2029}]",
            '(' if rest.peek() == Some(&'?') => {
                rest.next();
                if rest.next() != Some(':') {
                    return Err("uses (?...), of which only (?:...) is supported".into());
                }
                out += "(?:";
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::compile;

    #[test]
    fn patterns_mean_what_they_mean_in_javascript() {
        for (pattern, yes, no) in [
            (r"^\d+$", "12", "١٢"),
            (r"^[\w-]+$", "a_b-9", "é"),
            (r"^\W$", "é", "a"),
            (r"^\s$", "\u{feff}", "\u{85}"),
            (r"^\S$", "\u{85}", "\u{a0}"),
            (r"^.$", "é", "\r"),
            (r"^[[&~]+$", "[&&~", "]"),
            (r"^a\/b\.c$", "a/b.c", "a/bxc"),
            (r"\bcat\b", "a cat", "cats"),
            (r"^(?:a|b){2}$", "ab", "abc"),
            (r"^\u0041$", "A", "B"),
            ("^a$", "a", "a\n"),
        ] {
            let compiled = compile(pattern).unwrap();
            assert!(compiled.is_match(yes), "{pattern} {yes:?}");
            assert!(!compiled.is_match(no), "{pattern} {no:?}");
        }
        for pattern in [
            "(?=a)",
            "(?i)a",
            r"(a)\1",
            r"\p{L}",
            r"\B",
            "[]a]",
            "[+--]",
            "(",
            "a\\",
            r"[\b]",
            "((a{100}){100}){100}",
        ] {
            assert!(compile(pattern).is_err(), "{pattern}");
        }
    }
}
