//! Every release publishes `advisories.json`: its own version, and the known
//! security problems of all versions. The CLI and the runtime read the one of the
//! newest release, to warn of problems in their own version and of newer
//! versions. They send nothing but the request for the file.

use std::cmp::Ordering;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Where release builds read the file. Other builds read nothing.
pub const ADDRESS: Option<&str> = option_env!("LOYAL_SERVER_ADVISORIES");
/// The day the release was made, such as 2026-12-18.
pub const RELEASED: Option<&str> = option_env!("LOYAL_SERVER_RELEASED");
/// `off` stops reading the file.
pub const UPDATE_CHECK: &str = "UPDATE_CHECK";
/// The file is small.
pub const LARGEST: usize = 1024 * 1024;

/// Whether the file may be read, from the value of [`UPDATE_CHECK`].
pub fn is_on(value: Option<&str>) -> Result<bool, String> {
    match value.unwrap_or_default() {
        "" | "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{UPDATE_CHECK} can only be \"on\" or \"off\"")),
    }
}

/// Such as 0.1.0 or 1.2.0-rc.1, which comes before 1.2.0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    numbers: [u64; 3],
    pre: Option<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let (numbers, pre) = match text.split_once('-') {
            Some((numbers, pre)) if !pre.is_empty() => (numbers, Some(pre.to_string())),
            Some(_) => return None,
            None => (text, None),
        };
        let mut parts = numbers.split('.');
        let mut number = || {
            let part = parts.next()?;
            let is_plain = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
            is_plain.then(|| part.parse().ok()).flatten()
        };
        let numbers = [number()?, number()?, number()?];
        parts.next().is_none().then_some(Self { numbers, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.numbers
            .cmp(&other.numbers)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(one), Some(other)) => one.cmp(other),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        let [major, minor, patch] = self.numbers;
        write!(formatter, "{major}.{minor}.{patch}")?;
        match &self.pre {
            Some(pre) => write!(formatter, "-{pre}"),
            None => Ok(()),
        }
    }
}

/// Newer files may have more fields, which older programs ignore.
#[derive(Deserialize)]
struct File {
    latest: String,
    #[serde(default)]
    advisories: Vec<Advisory>,
}

/// A known security problem.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Advisory {
    /// Such as the GitHub security advisory's, GHSA-xxxx-xxxx-xxxx.
    pub id: String,
    pub summary: String,
    /// The first version with the problem. All before it have it too, if not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub introduced: Option<String>,
    /// The first version without it. No release fixes it yet, if not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug)]
pub struct Advisories {
    latest: Version,
    advisories: Vec<Advisory>,
}

/// What one version learns from the file.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct News {
    /// The problems of this version.
    pub problems: Vec<Advisory>,
    /// The newest release, if it is newer than this version.
    pub newer: Option<String>,
}

impl Advisories {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let version =
            |text: &str| Version::parse(text).ok_or_else(|| format!("{text:?} is not a version"));
        let latest = version(&file.latest)?;
        let mut advisories = file.advisories;
        for advisory in &mut advisories {
            for text in [&advisory.introduced, &advisory.fixed]
                .into_iter()
                .flatten()
            {
                version(text)?;
            }
            // Shown as links.
            advisory.url = advisory
                .url
                .take()
                .filter(|url| url.starts_with("https://"));
        }
        Ok(Self { latest, advisories })
    }

    pub fn news(&self, own: &str) -> News {
        let Some(own) = Version::parse(own) else {
            return News {
                problems: Vec::new(),
                newer: None,
            };
        };
        let parse = |text: &Option<String>| text.as_deref().and_then(Version::parse);
        let problems = self.advisories.iter().filter(|advisory| {
            let after = parse(&advisory.introduced).is_none_or(|first| first <= own);
            let before = parse(&advisory.fixed).is_none_or(|fixed| own < fixed);
            after && before
        });
        News {
            problems: problems.cloned().collect(),
            newer: (self.latest > own).then(|| self.latest.to_string()),
        }
    }
}

impl News {
    pub fn is_quiet(&self) -> bool {
        self.problems.is_empty() && self.newer.is_none()
    }

    /// Such as "a known security problem" or "3 known security problems".
    pub fn problems_named(&self) -> String {
        match self.problems.len() {
            1 => "a known security problem".into(),
            count => format!("{count} known security problems"),
        }
    }

    /// One line for each problem, below a warning.
    pub fn problem_lines(&self) -> String {
        let mut lines = String::new();
        for problem in &self.problems {
            lines += &format!("\n  {}: {}", problem.id, problem.summary);
            if let Some(url) = &problem.url {
                lines += &format!(" {url}");
            }
        }
        lines
    }

    /// What to move to, or that there is nothing yet.
    pub fn fix(&self) -> String {
        match &self.newer {
            Some(newer) => format!("version {newer}"),
            None => "a fixed version, once it is released".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_ordered_as_semantic_versioning_says() {
        let order = ["0.1.0", "0.1.1", "0.2.0-rc.1", "0.2.0", "0.10.0", "1.0.0"];
        let parsed: Vec<_> = order
            .iter()
            .map(|text| Version::parse(text).unwrap())
            .collect();
        assert!(
            parsed.windows(2).all(|pair| pair[0] < pair[1]),
            "{parsed:?}"
        );
        assert_eq!(parsed[2].to_string(), "0.2.0-rc.1");
        for wrong in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "1.2.3-", "+1.2.3", "01.2.a",
        ] {
            assert_eq!(Version::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn each_version_learns_its_own_problems() {
        let file = r#"{
            "latest": "0.3.0",
            "advisories": [
                { "id": "A", "summary": "old", "fixed": "0.2.0" },
                { "id": "B", "summary": "new", "introduced": "0.2.0", "fixed": "0.2.1", "url": "https://b" },
                { "id": "C", "summary": "open", "introduced": "0.3.0" }
            ],
            "later": "fields that this version does not know"
        }"#;
        let advisories = Advisories::parse(file).unwrap();
        let ids = |own: &str| {
            let news = advisories.news(own);
            let ids: Vec<_> = news
                .problems
                .iter()
                .map(|problem| problem.id.clone())
                .collect();
            (ids.join(""), news.newer)
        };
        assert_eq!(ids("0.1.0"), ("A".into(), Some("0.3.0".into())));
        assert_eq!(ids("0.2.0"), ("B".into(), Some("0.3.0".into())));
        assert_eq!(ids("0.2.1"), ("".into(), Some("0.3.0".into())));
        assert_eq!(ids("0.3.0"), ("C".into(), None));
        assert_eq!(ids("0.4.0"), ("C".into(), None));

        let news = advisories.news("0.2.0");
        assert_eq!(news.problems_named(), "a known security problem");
        assert_eq!(news.problem_lines(), "\n  B: new https://b");
        assert_eq!(news.fix(), "version 0.3.0");
        assert_eq!(
            advisories.news("0.4.0").fix(),
            "a fixed version, once it is released"
        );
        assert!(advisories.news("0.2.1").problems.is_empty());
        assert!(!advisories.news("0.2.1").is_quiet());
    }

    #[test]
    fn files_with_mistakes_are_refused() {
        assert!(Advisories::parse("{}").is_err());
        assert!(Advisories::parse(r#"{ "latest": "next" }"#).is_err());
        let wrong = r#"{ "latest": "0.1.0", "advisories": [{ "id": "A", "summary": "x", "fixed": "soon" }] }"#;
        assert!(Advisories::parse(wrong).unwrap_err().contains("soon"));
        assert!(
            Advisories::parse(r#"{ "latest": "0.1.0" }"#)
                .unwrap()
                .news("0.1.0")
                .is_quiet()
        );
    }

    #[test]
    fn links_are_only_https() {
        let file = r#"{ "latest": "0.1.0", "advisories": [
            { "id": "A", "summary": "x", "url": "javascript:alert(1)" },
            { "id": "B", "summary": "y", "url": "https://b" }
        ] }"#;
        let news = Advisories::parse(file).unwrap().news("0.1.0");
        assert_eq!(news.problems[0].url, None);
        assert_eq!(news.problems[1].url.as_deref(), Some("https://b"));
    }

    #[test]
    fn only_on_or_off() {
        assert_eq!(is_on(None), Ok(true));
        assert_eq!(is_on(Some("on")), Ok(true));
        assert_eq!(is_on(Some("off")), Ok(false));
        assert!(is_on(Some("no")).is_err());
    }
}
