//! Once a day, the server reads the advisory file of the newest release, so that
//! operators hear of security problems in this runtime. It sends nothing about
//! the app or its users: the request is a plain `GET` of the file.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_updates::{Advisories, LARGEST, News};
use url::Url;

use crate::fetch::{Allowed, Content, Fetcher, Outside, Question};
use crate::log::{log, log_warn};

const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// Where GitHub sends downloads of release files.
const GITHUB_FILES: [&str; 2] = [
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Updates {
    address: Url,
    allowed: Vec<Allowed>,
    fetcher: Fetcher,
    /// From the last time that the file was read.
    news: Mutex<Option<News>>,
}

impl Updates {
    /// Nothing for builds that are not from a release, or if the operator says so.
    pub fn of_release(is_on: bool, outside: Outside) -> Option<Arc<Self>> {
        let address = app_updates::ADDRESS.filter(|_| is_on)?;
        match Self::new(address, outside) {
            Ok(updates) => Some(updates.into()),
            Err(problem) => {
                log_warn!("security advisories cannot be read: {problem}");
                None
            }
        }
    }

    pub fn new(address: &str, outside: Outside) -> Result<Self, String> {
        let address = Url::parse(address).map_err(|_| "the address is not valid")?;
        // Releases may be tried on this computer before they are made.
        let private = address.scheme() == "http" && address.host_str() == Some("127.0.0.1");
        let mut allowed = vec![Allowed::for_url(&address, private)?];
        if address.host_str() == Some("github.com") {
            for host in GITHUB_FILES {
                let url = Url::parse(&format!("https://{host}/")).expect("is an address");
                allowed.push(Allowed::for_url(&url, false)?);
            }
        }
        let agent = format!("loyal-server-runtime/{VERSION}");
        Ok(Self {
            address,
            allowed,
            fetcher: Fetcher::new(Vec::new(), agent, outside),
            news: Mutex::default(),
        })
    }

    /// Reads the file, and keeps what it says of this runtime.
    pub async fn read(&self) -> Result<News, String> {
        let mut headers = BTreeMap::new();
        headers.insert("accept".into(), "application/json".into());
        let question = Question {
            url: self.address.to_string(),
            method: "GET".into(),
            headers,
            body: Content::default(),
        };
        let answer = self.fetcher.ask(&question, &self.allowed).await?;
        if answer.status != 200 {
            return Err(format!("the file is not there: {}", answer.status));
        }
        let text = answer.body.text();
        if text.len() > LARGEST {
            return Err("the file is too large".into());
        }
        let news = Advisories::parse(&text)
            .map_err(|problem| format!("the file is not valid: {problem}"))?
            .news(VERSION);
        *self.news.lock().expect("nothing panics with it") = Some(news.clone());
        Ok(news)
    }

    /// From the last time that the file was read.
    pub fn news(&self) -> Option<News> {
        self.news.lock().expect("nothing panics with it").clone()
    }

    /// Reads the file now, and then every day.
    pub fn watch(self: Arc<Self>) {
        tokio::spawn(async move {
            loop {
                match self.read().await {
                    Ok(news) => {
                        if let Some(text) = warning(&news) {
                            log_warn!("{text}");
                        }
                    }
                    Err(problem) => log!("security advisories cannot be read: {problem}"),
                }
                tokio::time::sleep(EVERY).await;
            }
        });
    }
}

/// What operators must hear: the problems of this runtime, and what fixes them.
pub fn warning(news: &News) -> Option<String> {
    if news.problems.is_empty() {
        return None;
    }
    Some(format!(
        "This runtime, {VERSION}, has {}. Rebuild the app with {}{}",
        news.problems_named(),
        news.fix(),
        news.problem_lines()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::Answer;

    fn serving(status: u16, body: &str) -> (Outside, Arc<Mutex<Vec<Question>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let kept = asked.clone();
        let body = body.to_string();
        let outside = Outside::Test(Box::new(move |question: Question| {
            kept.lock().unwrap().push(question);
            let body = body.clone();
            Box::pin(async move {
                Ok(Answer {
                    status,
                    headers: BTreeMap::new(),
                    body: Content::Text(body),
                })
            })
        }));
        (outside, asked)
    }

    const ADDRESS: &str =
        "https://github.com/owner/loyal-server/releases/latest/download/advisories.json";

    #[tokio::test]
    async fn the_server_hears_of_its_own_problems() {
        let file = r#"{ "latest": "99.0.0", "advisories": [
            { "id": "GHSA-1", "summary": "it leaks", "fixed": "99.0.0" },
            { "id": "GHSA-2", "summary": "long gone", "fixed": "0.0.1" }
        ] }"#;
        let (outside, asked) = serving(200, file);
        let updates = Updates::new(ADDRESS, outside).unwrap();
        assert_eq!(updates.news(), None);
        let news = updates.read().await.unwrap();
        assert_eq!(updates.news().as_ref(), Some(&news));
        assert_eq!(news.newer.as_deref(), Some("99.0.0"));
        let text = warning(&news).unwrap();
        assert!(
            text.starts_with(&format!("This runtime, {VERSION}, has a known security problem. Rebuild the app with version 99.0.0")),
            "{text}"
        );
        assert!(
            text.contains("GHSA-1: it leaks") && !text.contains("GHSA-2"),
            "{text}"
        );

        // Nothing but the request for the file.
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].url, ADDRESS);
        assert_eq!(asked[0].method, "GET");
        assert_eq!(asked[0].body, Content::default());
        let mut names: Vec<_> = asked[0].headers.keys().cloned().collect();
        names.sort();
        assert_eq!(
            names,
            ["accept", "accept-encoding", "user-agent"],
            "{:?}",
            asked[0].headers
        );
    }

    #[tokio::test]
    async fn a_missing_or_wrong_file_changes_nothing() {
        let (outside, _) = serving(200, r#"{ "latest": "0.0.1" }"#);
        let updates = Updates::new(ADDRESS, outside).unwrap();
        let news = updates.read().await.unwrap();
        assert!(news.is_quiet() && warning(&news).is_none());

        for (status, body) in [
            (404, "Not Found"),
            (200, "<html>"),
            (200, r#"{"latest":"soon"}"#),
        ] {
            let (outside, _) = serving(status, body);
            let updates = Updates::new(ADDRESS, outside).unwrap();
            assert!(updates.read().await.is_err(), "{status} {body}");
            assert_eq!(updates.news(), None);
        }
    }

    #[tokio::test]
    async fn only_the_release_and_its_files_are_asked() {
        let (outside, _) = serving(302, "");
        let updates = Updates::new("https://example.com/advisories.json", outside).unwrap();
        let hosts: Vec<_> = updates
            .allowed
            .iter()
            .map(|allowed| allowed.host.clone())
            .collect();
        assert_eq!(hosts, ["example.com"]);
        let (outside, _) = serving(200, "");
        let updates = Updates::new(ADDRESS, outside).unwrap();
        let hosts: Vec<_> = updates
            .allowed
            .iter()
            .map(|allowed| allowed.host.clone())
            .collect();
        assert_eq!(hosts, ["github.com", GITHUB_FILES[0], GITHUB_FILES[1]]);
        assert!(updates.allowed.iter().all(|allowed| !allowed.private));
    }
}
