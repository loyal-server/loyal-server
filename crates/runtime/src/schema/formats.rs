//! Kinds of text with a fixed form.

use std::sync::LazyLock;

use regex::Regex;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    Email,
    Url,
    Date,
    DateTime,
}

/// What browsers accept in an email field.
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    let label = "[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?";
    let name = "[a-zA-Z0-9.!#$%&'*+/=?^_`{|}~-]+";
    Regex::new(&format!(r"^{name}@{label}(?:\.{label})*$")).expect("is valid")
});

impl Format {
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "email" => Self::Email,
            "uri" => Self::Url,
            "date" => Self::Date,
            "date-time" => Self::DateTime,
            _ => return None,
        })
    }

    pub fn rule(self) -> &'static str {
        match self {
            Self::Email => "must be an email address",
            Self::Url => "must be an address such as https://example.com",
            Self::Date => "must be a date such as 2026-01-31",
            Self::DateTime => "must be a date and time such as 2026-01-31T10:00:00Z",
        }
    }

    pub fn accepts(self, text: &str) -> bool {
        match self {
            Self::Email => text.len() <= 254 && EMAIL.is_match(text),
            // The parser repairs some mistakes, but others would see them.
            Self::Url => {
                let allowed = |c: u8| c.is_ascii_graphic() && !br#"<>"\^`{|}"#.contains(&c);
                text.bytes().all(allowed) && Url::parse(text).is_ok()
            }
            Self::Date => is_date(text.as_bytes()),
            Self::DateTime => is_date_time(text.as_bytes()).is_some(),
        }
    }
}

fn number(digits: &[u8]) -> Option<u32> {
    let is_number = !digits.is_empty() && digits.iter().all(u8::is_ascii_digit);
    is_number.then(|| {
        digits
            .iter()
            .fold(0, |n, digit| n * 10 + u32::from(digit - b'0'))
    })
}

fn is_date(text: &[u8]) -> bool {
    let [y1, y2, y3, y4, b'-', m1, m2, b'-', d1, d2] = *text else {
        return false;
    };
    let parts = (
        number(&[y1, y2, y3, y4]),
        number(&[m1, m2]),
        number(&[d1, d2]),
    );
    let (Some(year), Some(month), Some(day)) = parts else {
        return false;
    };
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// RFC 3339, but without leap seconds, which `Date` cannot read.
fn is_date_time(text: &[u8]) -> Option<()> {
    let (date, time) = text.split_at_checked(10)?;
    let time = time.strip_prefix(b"T")?;
    let (clock, rest) = time.split_at_checked(8)?;
    let [h1, h2, b':', m1, m2, b':', s1, s2] = *clock else {
        return None;
    };
    let below = |digits: [u8; 2], end| number(&digits).filter(|number| *number < end);
    below([h1, h2], 24)?;
    below([m1, m2], 60)?;
    below([s1, s2], 60)?;
    let zone = match rest.strip_prefix(b".") {
        None => rest,
        Some(fraction) => {
            let digits = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
            let (_, zone) = fraction.split_at(digits);
            (1..=9).contains(&digits).then_some(zone)?
        }
    };
    if let [b'+' | b'-', h1, h2, b':', m1, m2] = *zone {
        below([h1, h2], 24)?;
        below([m1, m2], 60)?;
    } else if zone != b"Z" {
        return None;
    }
    is_date(date).then_some(())
}

#[cfg(test)]
mod tests {
    use super::Format;

    #[test]
    fn formats() {
        let cases: [(_, &[&str], &[&str]); 4] = [
            (
                Format::Email,
                &["a@b.co", "a+b.c@x-y.example"],
                &[
                    "", "a", "a@", "@b", "a b@c.d", "a@b.co\n", "a@-b.co", "a@b@c",
                ],
            ),
            (
                Format::Url,
                &[
                    "https://a.example/b?c=%20#d",
                    "http://localhost:1",
                    "https://[::1]/",
                ],
                &[
                    "",
                    "a.example",
                    "https://",
                    "https://a b",
                    "https://a\n",
                    "https://a:99999",
                    "https://é.example",
                ],
            ),
            (
                Format::Date,
                &["2026-12-31", "2024-02-29", "2000-02-29"],
                &[
                    "2026-02-29",
                    "1900-02-29",
                    "2026-13-01",
                    "2026-04-31",
                    "2026-1-1",
                    "2026-01-00",
                    "+026-01-01",
                ],
            ),
            (
                Format::DateTime,
                &[
                    "2026-12-15T23:59:59Z",
                    "2026-12-15T00:00:00.123Z",
                    "2026-12-15T00:00:00-07:00",
                ],
                &[
                    "2026-12-15",
                    "2026-12-15T00:00:00",
                    "2026-12-15 00:00:00Z",
                    "2026-12-15T24:00:00Z",
                    "2026-12-15T00:00:60Z",
                    "2026-12-15T00:00:00.Z",
                    "2026-12-15T00:00:00+0700",
                    "2026-12-1é",
                ],
            ),
        ];
        for (format, good, bad) in cases {
            for text in good {
                assert!(format.accepts(text), "{format:?} {text:?}");
            }
            for text in bad {
                assert!(!format.accepts(text), "{format:?} {text:?}");
            }
        }
    }
}
