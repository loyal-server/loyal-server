//! Entry points for the fuzz targets in `fuzz/`, which reach parts that are not
//! otherwise public. Only in builds with `--cfg fuzzing`, as cargo-fuzz makes
//! them. Each checks what must hold whatever the input, not only that nothing
//! panics.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use axum::http::header::LOCATION;
use url::Url;

use crate::auth::agents::{self, clients};
use crate::auth::pages::Form;
use crate::fetch::{Allowed, Answer, Content, Fetcher, Outside, Question};
use crate::http;
use crate::wire;

const ALLOWED: &str = "example.com";

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_all().build().expect("a runtime starts")
    })
}

/// Answers every request that reaches it, which must be one to the allowed host.
/// A body of `go:ADDRESS` is answered with a redirect there.
fn fetcher() -> &'static Fetcher {
    static FETCHER: OnceLock<Fetcher> = OnceLock::new();
    FETCHER.get_or_init(|| {
        let outside = Outside::Test(Box::new(|question: Question| {
            let url = Url::parse(&question.url).expect("only checked addresses go out");
            assert_eq!(url.host_str(), Some(ALLOWED), "{}", question.url);
            assert_eq!(url.scheme(), "https", "{}", question.url);
            let mut headers = BTreeMap::new();
            let text = question.body.text();
            let status = match text.strip_prefix("go:") {
                Some(place) => {
                    headers.insert("location".into(), place.into());
                    302
                }
                None => 200,
            };
            Box::pin(async move {
                Ok(Answer {
                    status,
                    headers,
                    body: Content::Text(text),
                })
            })
        }));
        let url = Url::parse(&format!("https://{ALLOWED}/")).expect("is an address");
        let allowed = vec![Allowed::for_url(&url, false).expect("is allowed")];
        Fetcher::new(allowed, "fuzzing/1".into(), outside)
    })
}

/// What the server reads from a worker, which runs app code and may have been
/// taken over: frames, messages and requests.
pub fn worker_message(bytes: &[u8]) {
    if let Some(header) = bytes.first_chunk::<4>() {
        let _ = wire::length(*header);
    }
    let _ = serde_json::from_slice::<wire::FromWorker>(bytes);
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    if let Ok(http::Question::Fetch(question)) = serde_json::from_str(text) {
        let given = runtime().block_on(fetcher().answer(question.get()));
        serde_json::from_str::<serde_json::Value>(given.json.get()).expect("answers are JSON");
    }
}

/// Forms and queries that browsers and agents send to the sign-in pages and the
/// OAuth server.
pub fn oauth_form(bytes: &[u8]) {
    let form = Form::parse(bytes);
    let _ = form.all("scope").count();
    let text = String::from_utf8_lossy(bytes);
    let _ = agents::is_verifier(&text);
    let _ = agents::challenge(&text);
    // Where a browser goes after signing in stays in the app, as browsers read it.
    for page in [
        crate::auth::local_page(&text),
        crate::auth::next_page(Some(&text)),
    ] {
        let base = Url::parse("https://app.example/").expect("is an address");
        let went = base.join(&page).expect("the page is an address");
        assert!(
            page.starts_with('/') && !page.starts_with("//"),
            "{text:?} gave {page:?}"
        );
        assert_eq!(went.origin(), base.origin(), "{text:?} gave {page:?}");
    }
}

/// An agent's client ID, an address it asks to be sent back to, and its
/// document, on three lines.
pub fn agent_document(bytes: &[u8]) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let mut lines = text.splitn(3, '\n');
    let (Some(id), Some(redirect), Some(document)) = (lines.next(), lines.next(), lines.next())
    else {
        return;
    };
    for local in [false, true] {
        if let Ok(url) = clients::check_address(id, local) {
            assert_eq!(url.as_str(), id);
            assert!(
                url.scheme() == "https" || local && clients::is_local(&url),
                "{id}"
            );
        }
    }
    let Ok(client) = clients::read(id, document) else {
        return;
    };
    if !client.allows(redirect) {
        return;
    }
    let asked = Url::parse(redirect).expect("allowed addresses are addresses");
    if !clients::is_local(&asked) {
        assert!(
            asked.scheme() == "https" && client.redirect_uris.iter().any(|known| known == redirect),
            "{redirect} is not listed"
        );
    }
    // The code goes there, and nowhere else.
    let response = agents::send_back("https://app.example", redirect, Some(text), ("code", "c"));
    let location = response.headers()[LOCATION].to_str().expect("is text");
    let went = Url::parse(location).expect("is an address");
    assert_eq!(
        went.origin(),
        asked.origin(),
        "{redirect} became {location}"
    );
    assert_eq!(went.path(), asked.path(), "{redirect} became {location}");
}
