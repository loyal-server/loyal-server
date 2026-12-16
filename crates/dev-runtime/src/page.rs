//! What the browser gets: the app's own answers, and a script in every page that
//! reloads it and shows problems.

use std::convert::Infallible;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap};
use axum::http::{Response, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use runtime::{Detail, error};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::WatchStream;

use crate::Shown;

/// Below `/_app/`, which apps cannot use themselves.
const SCRIPT: &str = "/_app/_dev/page.js";
const EVENTS: &str = "/_app/_dev/events";

type Watching = watch::Receiver<Shown>;

pub async fn serve(listener: TcpListener, watching: Watching) {
    let app = Router::new().fallback(answer).with_state(watching);
    if let Err(error) = axum::serve(listener, app).await {
        eprintln!("the server stopped: {error}");
        std::process::exit(1);
    }
}

/// Any website can point its own domain name at this computer, and would then
/// count as the same site as the app. It cannot fake this header, though.
fn is_local(headers: &HeaderMap) -> bool {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    let Some(host) = host else {
        return false;
    };
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    };
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "localhost" | "127.0.0.1" | "[::1]") || name.ends_with(".localhost")
}

async fn answer(State(watching): State<Watching>, mut request: Request) -> Response<Body> {
    if !is_local(request.headers()) {
        let message = "In development, the app answers only at localhost";
        return error(StatusCode::FORBIDDEN, "wrong_host", message);
    }
    match request.uri().path() {
        SCRIPT => {
            let headers = [
                (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ];
            return (headers, include_str!("page.js")).into_response();
        }
        EVENTS => return events(watching),
        _ => {}
    }
    let shown = watching.borrow().clone();
    let Some(server) = shown.server else {
        // The script fills this page, and reloads it when the app works.
        let page = page("<!doctype html><title>Building</title>", "");
        return (StatusCode::SERVICE_UNAVAILABLE, page).into_response();
    };
    // Pages change without their file changing, because of the version we add.
    request.headers_mut().remove(header::IF_NONE_MATCH);
    let mut response = server.answer(request).await;
    if let Some(Detail(reason)) = response.extensions_mut().remove() {
        return explain(response, &reason).await;
    }
    let kind = response.headers().get(header::CONTENT_TYPE);
    let is_page = kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/html"));
    if response.status() != StatusCode::OK || !is_page {
        return response;
    }
    let html = body(response).await;
    page(&String::from_utf8_lossy(&html), &shown.version).into_response()
}

/// It is in memory already, so this cannot fail or wait.
async fn body(response: Response<Body>) -> Bytes {
    let body = to_bytes(response.into_body(), usize::MAX).await;
    body.unwrap_or_default()
}

/// Adds the reason that a finished app only writes to its log.
async fn explain(response: Response<Body>, reason: &str) -> Response<Body> {
    let status = response.status();
    let mut content: Value = serde_json::from_slice(&body(response).await).unwrap_or_default();
    content["error"]["detail"] = reason.into();
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        content.to_string(),
    )
        .into_response()
}

/// Tells a page about the current state, and then about every change.
fn events(watching: Watching) -> Response<Body> {
    let events = WatchStream::new(watching).map(|shown| {
        let state = json!({ "version": shown.version, "problem": shown.problem });
        Ok::<_, Infallible>(Event::default().data(state.to_string()))
    });
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

fn page(html: &str, version: &str) -> impl IntoResponse {
    let script = format!("<script src=\"{SCRIPT}\" data-version=\"{version}\"></script>");
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    // Browsers accept a script after the end of the page.
    (headers, format!("{html}{script}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_names_are_answered() {
        let check = |host: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, host.parse().unwrap());
            is_local(&headers)
        };
        for host in [
            "localhost",
            "LOCALHOST:3000",
            "127.0.0.1:3000",
            "[::1]:3000",
            "[::1]",
            "shop.localhost:3000",
        ] {
            assert!(check(host), "{host}");
        }
        for host in [
            "",
            "evil.example",
            "evil.example:3000",
            "localhost.evil.example",
            "evil-localhost",
            "127.0.0.1.evil.example:3000",
            "localhost:evil",
            "192.168.1.5:3000",
        ] {
            assert!(!check(host), "{host}");
        }
        assert!(!is_local(&HeaderMap::new()));
    }
}
