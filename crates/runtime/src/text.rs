//! Text from app code, on its way to a terminal or log file.

/// Keeps app code from writing control sequences, or lines that look like ours.
pub fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.trim_end().chars() {
        match c {
            '\n' => out.push_str("\n    "),
            '\t' => out.push(c),
            // The second group can reorder or hide what is shown.
            c if c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') =>
            {
                out.extend(c.escape_unicode());
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::printable;

    #[test]
    fn control_characters_are_shown_not_sent() {
        assert_eq!(printable("a\tb é 日本"), "a\tb é 日本");
        assert_eq!(printable("a\nb\n"), "a\n    b");
        assert_eq!(printable("\x1b[2J\r\u{202e}"), "\\u{1b}[2J\\u{d}\\u{202e}");
    }
}
