//! HTTP in front of the static files and endpoints. Phase 05 makes this ready
//! for the open internet.

use std::sync::Arc;
use std::time::Duration;

use app_bundle::Bundle;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, Response, StatusCode};
use serde_json::json;
use serde_json::value::RawValue;

use crate::app::{App, Endpoint};
use crate::pool::{Options, Pool, Refused};
use crate::positions::Positions;
use crate::text::printable;
use crate::wire::{Outcome, Reply};
use crate::{Result, load, site};

const MAX_BODY: usize = 1024 * 1024;
const BODY_TIME: Duration = Duration::from_secs(10);
/// How long unfinished requests get when the server stops.
const STOP_TIME: Duration = Duration::from_secs(10);

/// A loaded app, with workers ready to run its endpoints.
pub struct Endpoints {
    app: App,
    positions: Positions,
    pool: Pool,
}

impl Endpoints {
    pub async fn start(bundle: &Bundle, options: &Options) -> Result<Self> {
        let loaded = load::load(bundle).await?;
        Ok(Self {
            pool: Pool::start(loaded.snapshot, options).await?,
            positions: Positions::new(bundle),
            app: loaded.app,
        })
    }

    pub fn app(&self) -> &App {
        &self.app
    }
}

/// The two halves of an app. Development replaces them separately.
#[derive(Clone)]
pub struct Server {
    pub endpoints: Arc<Endpoints>,
    /// Holds the static files.
    pub site: Arc<Bundle>,
}

/// Comes with a response when a call failed, and says why. It is not part of
/// what is sent, since it can contain data or hints for attackers.
#[derive(Clone)]
pub struct Detail(pub String);

/// Runs until the process is asked to stop.
pub async fn serve(listener: tokio::net::TcpListener, server: Server) -> Result<()> {
    let app = Router::new().fallback(answer).with_state(server);
    let (stop, mut stopping) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        asked_to_stop().await;
        let _ = stop.send(true);
    });
    let mut also_stopping = stopping.clone();
    let serving = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = stopping.wait_for(|stop| *stop).await;
    });
    tokio::select! {
        result = serving.into_future() => result.map_err(|error| error.to_string()),
        () = async {
            let _ = also_stopping.wait_for(|stop| *stop).await;
            tokio::time::sleep(STOP_TIME).await;
        } => Ok(()),
    }
}

async fn asked_to_stop() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("can listen for signals");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

pub fn error(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    let body = json!({ "error": { "code": code, "message": message } });
    json_response(status, body.to_string())
}

fn json_response(status: StatusCode, body: String) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    let json = HeaderValue::from_static("application/json");
    headers.insert(header::CONTENT_TYPE, json);
    // Answers can depend on the user.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn answer(State(server): State<Server>, request: Request) -> Response<Body> {
    server.answer(request).await
}

impl Server {
    pub async fn answer(&self, request: Request) -> Response<Body> {
        let mut response = route(self, request).await;
        // Browsers must not guess that an answer is a script or page.
        response.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        response
    }
}

async fn route(server: &Server, request: Request) -> Response<Body> {
    let path = request.uri().path();
    let mut methods = Vec::new();
    for (index, endpoint) in server.endpoints.app.endpoints.iter().enumerate() {
        if endpoint.path == path {
            if endpoint.method == request.method().as_str() {
                return call(&server.endpoints, index, endpoint, request).await;
            }
            methods.push(endpoint.method.as_str());
        }
    }
    if !methods.is_empty() {
        return wrong_method(&methods.join(", "));
    }

    let headers = request.headers();
    let file = site::find(&server.site, path).or_else(|| {
        // An address inside the front end, which shows the right view itself.
        let wants_page = headers
            .get(header::ACCEPT)
            .and_then(|accept| accept.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html"));
        let is_own = path.starts_with("/_app/");
        (wants_page && !is_own).then(|| site::page(&server.site))?
    });
    let Some(file) = file else {
        return error(StatusCode::NOT_FOUND, "not_found", "There is nothing here");
    };
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return wrong_method("GET, HEAD");
    }
    site::respond(&server.site, &file, headers)
}

fn wrong_method(allowed: &str) -> Response<Body> {
    let message = format!("Use {allowed}");
    let mut response = error(StatusCode::METHOD_NOT_ALLOWED, "wrong_method", &message);
    let allowed = HeaderValue::from_str(allowed).expect("is a list of methods");
    response.headers_mut().insert(header::ALLOW, allowed);
    response
}

fn is_json(headers: &HeaderMap) -> bool {
    let kind = headers.get(header::CONTENT_TYPE);
    let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
    let kind = kind.split(';').next().unwrap_or_default().trim();
    kind.eq_ignore_ascii_case("application/json")
}

/// The request body, checked to be JSON. An empty one is `null`.
async fn input(request: Request) -> std::result::Result<Box<RawValue>, Response<Body>> {
    let is_json = is_json(request.headers());
    let reading = to_bytes(request.into_body(), MAX_BODY);
    let body = match tokio::time::timeout(BODY_TIME, reading).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => {
            let message = "The request is larger than 1 MB, or was cut off";
            return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", message));
        }
        Err(_) => {
            let message = "The request took too long to arrive";
            return Err(error(StatusCode::REQUEST_TIMEOUT, "too_slow", message));
        }
    };
    if body.is_empty() {
        return Ok(RawValue::NULL.to_owned());
    }
    // Other sites can make a browser send a form or plain text here without
    // asking, but not this type.
    if !is_json {
        let message = "Send JSON, with the content type application/json";
        return Err(error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "not_json",
            message,
        ));
    }
    serde_json::from_slice(&body).map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            "This is not valid JSON",
        )
    })
}

async fn call(
    endpoints: &Endpoints,
    index: usize,
    endpoint: &Endpoint,
    request: Request,
) -> Response<Body> {
    let input = match input(request).await {
        Ok(input) => input,
        Err(response) => return response,
    };
    let name = &endpoint.name;
    // The log gets the reason, and the client only an outline.
    let failed = |status, code, message, reason: String| {
        eprintln!("{name} {reason}");
        let mut response = error(status, code, message);
        response.extensions_mut().insert(Detail(reason));
        response
    };
    let reply = endpoints.pool.call(index as u32, input).await;
    let Reply {
        outcome,
        logs,
        logs_dropped,
    } = match reply {
        Ok(reply) => reply,
        Err(refused) => {
            let status = StatusCode::SERVICE_UNAVAILABLE;
            let mut response = match refused {
                Refused::Busy => error(status, "busy", "The server is busy. Try again soon"),
                Refused::Stopped => {
                    let reason = "was cut off: its worker was stopped during the call";
                    let message = "The request could not be finished";
                    failed(status, "stopped", message, reason.into())
                }
            };
            let retry = HeaderValue::from_static("1");
            response.headers_mut().insert(header::RETRY_AFTER, retry);
            return response;
        }
    };
    let translate = |text: &str| printable(&endpoints.positions.translate(text));
    for line in logs {
        eprintln!("{name}: {}", translate(&line));
    }
    if logs_dropped > 0 {
        eprintln!("{name}: {logs_dropped} more log lines were dropped");
    }
    let internal = StatusCode::INTERNAL_SERVER_ERROR;
    match outcome {
        Outcome::Done(output) => json_response(StatusCode::OK, output.get().into()),
        Outcome::Failed(problem) => {
            let reason = format!("failed: {}", translate(&problem));
            failed(internal, "internal", "Internal error", reason)
        }
        Outcome::Time => {
            let reason = "was stopped: it took too long";
            let status = StatusCode::GATEWAY_TIMEOUT;
            failed(status, "time_limit", "This took too long", reason.into())
        }
        Outcome::Memory => {
            let reason = "was stopped: it used too much memory";
            let message = "This needed too much memory";
            failed(internal, "memory_limit", message, reason.into())
        }
    }
}
