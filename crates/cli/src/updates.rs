//! `check` and `build` warn when this version has a known security problem, from
//! the advisory file of the newest release, which is read at most once a day.
//! Nothing else is sent: the request is a plain `GET` of the file.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime};

use app_updates::{Advisories, LARGEST, News, UPDATE_CHECK};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);
/// A build waits no longer for it.
const WAIT: Duration = Duration::from_secs(5);

/// Prints what developers must hear, if anything.
pub fn warn() {
    let is_on = app_updates::is_on(std::env::var(UPDATE_CHECK).ok().as_deref());
    let Some(address) = app_updates::ADDRESS.filter(|_| is_on.unwrap_or(true)) else {
        return;
    };
    let Ok(cache) = crate::download::cache() else {
        return;
    };
    if let Some(text) = news(address, &cache.join("advisories.json"))
        .as_ref()
        .and_then(text)
    {
        eprintln!("\n{text}");
    }
}

/// Also when the file cannot be read now, from the copy of the last time.
fn news(address: &str, kept: &Path) -> Option<News> {
    let age = std::fs::metadata(kept)
        .and_then(|file| file.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok());
    let fresh = match age {
        Some(age) if age < KEPT => None,
        _ => read(address)
            .ok()
            .filter(|text| Advisories::parse(text).is_ok()),
    };
    let text = match fresh {
        Some(text) => {
            if let Some(folder) = kept.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let _ = std::fs::write(kept, &text);
            text
        }
        None => std::fs::read_to_string(kept).ok()?,
    };
    Some(Advisories::parse(&text).ok()?.news(VERSION))
}

fn read(address: &str) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(WAIT))
        .build()
        .into();
    let mut text = String::new();
    let body = agent.get(address).call()?.into_body();
    let mut reader = body.into_reader().take(LARGEST as u64 + 1);
    reader.read_to_string(&mut text)?;
    if text.len() > LARGEST {
        return Err("the file is too large".into());
    }
    Ok(text)
}

fn text(news: &News) -> Option<String> {
    if !news.problems.is_empty() {
        let fix = news.fix();
        return Some(format!(
            "loyal-server {VERSION} has {}. Update to {fix}, and rebuild your apps with it{}",
            news.problems_named(),
            news.problem_lines()
        ));
    }
    let newer = news.newer.as_ref()?;
    Some(format!("loyal-server {newer} is out. This is {VERSION}"))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Serves `body`, and counts the requests.
    fn serve(body: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/advisories.json", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(std::result::Result::ok) {
                counted.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            }
        });
        (address, count)
    }

    const FILE: &str = r#"{ "latest": "99.0.0", "advisories": [
        { "id": "GHSA-1", "summary": "it leaks", "fixed": "99.0.0", "url": "https://example.com/1" }
    ] }"#;

    #[test]
    fn the_file_is_read_once_a_day() {
        let (address, count) = serve(FILE);
        let folder = tempfile::tempdir().unwrap();
        let kept = folder.path().join("cache/advisories.json");
        let first = news(&address, &kept).unwrap();
        assert_eq!(news(&address, &kept).unwrap(), first);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let text = text(&first).unwrap();
        assert_eq!(
            text,
            format!(
                "loyal-server {VERSION} has a known security problem. Update to version 99.0.0, and rebuild your apps with it\n  GHSA-1: it leaks https://example.com/1"
            )
        );

        // A day later it is read again, and the last copy stays if that fails.
        let old = SystemTime::now() - KEPT - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&kept)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(
            news("http://127.0.0.1:1/advisories.json", &kept),
            Some(first)
        );
    }

    #[test]
    fn nothing_is_said_without_news() {
        let quiet = News {
            problems: Vec::new(),
            newer: None,
        };
        assert_eq!(text(&quiet), None);
        let newer = News {
            newer: Some("99.0.0".into()),
            ..quiet
        };
        assert_eq!(
            text(&newer).unwrap(),
            format!("loyal-server 99.0.0 is out. This is {VERSION}")
        );
        let folder = tempfile::tempdir().unwrap();
        let kept = folder.path().join("advisories.json");
        assert_eq!(news("http://127.0.0.1:1/advisories.json", &kept), None);
        assert!(!kept.exists());
    }
}
