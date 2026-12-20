//! What the browser gets: the app's own answers, and a script in every page that
//! reloads it and shows problems.

use std::convert::Infallible;
use std::net::Ipv4Addr;

use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::header;
use axum::http::{Response, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use runtime::{Address, Detail, REQUEST_ID, error};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::WatchStream;

use crate::{Shown, sign_in};

/// Below `/_app/`, which apps cannot use themselves.
const SCRIPT: &str = "/_app/_dev/page.js";
const EVENTS: &str = "/_app/_dev/events";

/// Set by whoever only takes pictures of the pages. The script keeps a request
/// open, so a browser would wait forever for such a page to be done.
const NO_RELOAD: &str = "LOYAL_SERVER_NO_RELOAD";

type Watching = watch::Receiver<Shown>;

pub async fn serve(listener: TcpListener, watching: Watching) {
    let app = Router::new().fallback(answer).with_state(watching);
    if let Err(error) = axum::serve(listener, app).await {
        eprintln!("the server stopped: {error}");
        std::process::exit(1);
    }
}

async fn answer(State(watching): State<Watching>, mut request: Request) -> Response<Body> {
    // Any website can point its own domain name at this computer, and would then
    // count as the same site as the app. It cannot fake the host name, though.
    if Address::Local.check(&request).is_err() {
        let message = "In development, the app answers only its own pages at localhost";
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
    if let Some(response) = sign_in::answer(&server, &request) {
        return response;
    }
    // Only this computer can connect.
    let peer = Ipv4Addr::LOCALHOST.into();
    let mut response = server.answer(request, Some(peer)).await;
    if let Some(Detail(reason)) = response.extensions_mut().remove() {
        return explain(response, &reason).await;
    }
    let kind = response.headers().get(header::CONTENT_TYPE);
    let is_page = kind.is_some_and(|kind| kind.as_bytes().starts_with(b"text/html"));
    if response.status() != StatusCode::OK || !is_page {
        return response;
    }
    // With the same rules for browsers as in a finished app.
    let rules = response.headers().clone();
    let html = body(response).await;
    let mut page = page(&String::from_utf8_lossy(&html), &shown.version).into_response();
    for (name, value) in &rules {
        page.headers_mut().entry(name).or_insert(value.clone());
    }
    for name in [header::ETAG, header::CONTENT_LENGTH] {
        page.headers_mut().remove(name);
    }
    page
}

/// It is in memory already, so this cannot fail or wait.
async fn body(response: Response<Body>) -> Bytes {
    let body = to_bytes(response.into_body(), usize::MAX).await;
    body.unwrap_or_default()
}

/// Adds the reason that a finished app only writes to its log.
async fn explain(response: Response<Body>, reason: &str) -> Response<Body> {
    let status = response.status();
    let id = response.headers().get(REQUEST_ID).cloned();
    let mut content: Value = serde_json::from_slice(&body(response).await).unwrap_or_default();
    content["error"]["detail"] = reason.into();
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        content.to_string(),
    )
        .into_response();
    if let Some(id) = id {
        response.headers_mut().insert(REQUEST_ID, id);
    }
    response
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
    let script = match std::env::var_os(NO_RELOAD) {
        Some(_) => String::new(),
        None => format!("<script src=\"{SCRIPT}\" data-version=\"{version}\"></script>"),
    };
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    // Browsers accept a script after the end of the page.
    (headers, format!("{html}{script}\n"))
}
