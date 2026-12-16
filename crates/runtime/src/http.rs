//! HTTP in front of the static files and endpoints. Phase 05 makes this ready
//! for the open internet.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_bundle::Bundle;
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, Response, StatusCode};
use serde_json::json;
use serde_json::value::RawValue;

use crate::address::{Address, Foreign};
use crate::app::{App, Endpoint};
use crate::env::Env;
use crate::fetch::{Fetcher, Outside};
use crate::pool::{Asks, Options, QUEUE_TIME, Rules};
use crate::program::{Failure, Program};
use crate::queue::Gate;
use crate::schema::{Invalid, Schema};
use crate::text::printable;
use crate::{Result, query, site};

/// Followed by the name of an endpoint. Our own client uses this, so that pages do
/// not have to contain a list of all endpoints.
const CALL: &str = "/_app/call/";
const BODY_TIME: Duration = Duration::from_secs(10);
/// How long unfinished requests get when the server stops.
const STOP_TIME: Duration = Duration::from_secs(10);

/// How a request names its endpoint.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// With the endpoint's own method and path.
    Path,
    /// Always a POST request with JSON.
    Name,
}

/// A loaded app, with workers ready to run its endpoints.
pub struct Endpoints {
    app: App,
    program: Program,
    /// One for each endpoint.
    gates: Vec<Gate>,
}

impl Endpoints {
    /// What endpoints `fetch` comes from `outside`. `env` adds to the values in
    /// the environment.
    pub async fn start(
        bundle: &Bundle,
        options: &Options,
        outside: Outside,
        env: &HashMap<String, String>,
    ) -> Result<Self> {
        let rules = |app: &App| {
            let env = Env::read(&app.env, env, |name| std::env::var_os(name))?;
            if app.fetch.allow.is_empty() {
                let asks = Asks::Nothing;
                return Ok(Rules { asks, env });
            }
            let agent = format!("{}/{}", app.name, app.version);
            let fetcher = Arc::new(Fetcher::new(app.fetch.allow.clone(), agent, outside));
            let asks = Asks::Fetch(Arc::new(move |question| {
                let fetcher = fetcher.clone();
                Box::pin(async move { fetcher.answer(&question).await })
            }));
            Ok(Rules { asks, env })
        };
        let (app, program) = Program::start(bundle, options, App::parse, rules).await?;
        // One that hangs must not take every runtime.
        let half = (options.runtimes() / 2).max(1);
        let gate = |endpoint: &Endpoint| Gate::new(endpoint.limits.at_once.unwrap_or(half));
        let gates = app.endpoints.iter().map(gate).collect();
        Ok(Self {
            app,
            program,
            gates,
        })
    }

    pub fn app(&self) -> &App {
        &self.app
    }
}

/// The two halves of an app. Development replaces them separately.
#[derive(Clone)]
pub struct Server {
    endpoints: Arc<Endpoints>,
    site: Arc<Bundle>,
    address: Arc<Address>,
    /// Part of every answer.
    headers: Arc<HeaderMap>,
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
    /// `site` holds the static files.
    pub fn new(endpoints: Arc<Endpoints>, site: Arc<Bundle>, address: Arc<Address>) -> Self {
        let headers = endpoints.app.browser.headers(&address).into();
        Self {
            endpoints,
            site,
            address,
            headers,
        }
    }

    pub fn app(&self) -> &App {
        &self.endpoints.app
    }

    pub async fn answer(&self, request: Request) -> Response<Body> {
        let mut response = match self.address.check(&request) {
            Ok(()) => route(self, request).await,
            Err(foreign) => refuse(&self.address, foreign),
        };
        let headers = self.headers.iter();
        let headers = headers.map(|(name, value)| (name.clone(), value.clone()));
        response.headers_mut().extend(headers);
        response
    }
}

fn refuse(address: &Address, foreign: Foreign) -> Response<Body> {
    // Programs that try every address on the internet would fill the log.
    static FIRST: std::sync::Once = std::sync::Once::new();
    if foreign == Foreign::Host {
        FIRST.call_once(|| {
            eprintln!(
                "refused a request for another host name. The app answers only at {}. A proxy must pass on the Host header. Later ones are not logged",
                match address {
                    Address::Local => "localhost, until PUBLIC_URL is set".into(),
                    Address::Public(url) => url.to_string(),
                }
            );
        });
    }
    let (code, message) = match foreign {
        Foreign::Host => ("wrong_host", "The app does not answer at this address"),
        Foreign::Site => ("wrong_origin", "Pages of other sites cannot do this"),
    };
    error(StatusCode::FORBIDDEN, code, message)
}

async fn route(server: &Server, request: Request) -> Response<Body> {
    let path = request.uri().path();
    if let Some(name) = path.strip_prefix(CALL) {
        let endpoints = &server.endpoints;
        let mut list = endpoints.app.endpoints.iter();
        let Some(index) = list.position(|endpoint| endpoint.name == name) else {
            let message = "There is no endpoint with this name";
            return error(StatusCode::NOT_FOUND, "not_found", message);
        };
        return match *request.method() {
            Method::POST => call(endpoints, index, Way::Name, request).await,
            _ => wrong_method("POST"),
        };
    }
    let mut methods = Vec::new();
    for (index, endpoint) in server.endpoints.app.endpoints.iter().enumerate() {
        if endpoint.path == path {
            if endpoint.method == request.method().as_str() {
                return call(&server.endpoints, index, Way::Path, request).await;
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

async fn body(
    request: Request,
    way: Way,
    most_kb: usize,
) -> std::result::Result<Bytes, Response<Body>> {
    let is_json = is_json(request.headers());
    let reading = to_bytes(request.into_body(), most_kb * 1024);
    let body = match tokio::time::timeout(BODY_TIME, reading).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => {
            let message = format!("The request is larger than {most_kb} kB, or was cut off");
            return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &message));
        }
        Err(_) => {
            let message = "The request took too long to arrive";
            return Err(error(StatusCode::REQUEST_TIMEOUT, "too_slow", message));
        }
    };
    // Other sites can make a browser send a form or plain text here without
    // asking, but not this type.
    if !is_json && (way == Way::Name || !body.is_empty()) {
        let status = StatusCode::UNSUPPORTED_MEDIA_TYPE;
        let message = "Send JSON, with the content type application/json";
        return Err(error(status, "not_json", message));
    }
    Ok(body)
}

/// What the handler gets. Only data that the schema allows reaches a worker.
fn input(
    endpoint: &Endpoint,
    way: Way,
    query: &str,
    body: &[u8],
) -> std::result::Result<String, Response<Body>> {
    let bad = StatusCode::BAD_REQUEST;
    let invalid = |message| Err(error(bad, "invalid_input", message));
    let Some(schema) = &endpoint.input else {
        return match body.trim_ascii() {
            b"" | b"null" | b"{}" if query.is_empty() => Ok("null".into()),
            _ => invalid("This takes no input"),
        };
    };
    // Input in the wrong place would otherwise be ignored without a word.
    let from_query;
    let body = if way == Way::Path && query::is_used_by(&endpoint.method) {
        if !body.is_empty() {
            return invalid("Send the input in the address, such as ?name=value");
        }
        match query::read(query, schema) {
            Some(json) => from_query = json,
            None => return invalid("The address is not valid text"),
        }
        from_query.as_bytes()
    } else if !query.is_empty() {
        return invalid("Send the input as JSON, not in the address");
    } else {
        body
    };
    // So that nothing needs to be sent if every field is optional.
    let body = match body {
        b"" if schema.is_object() => b"{}".as_slice(),
        b"" => b"null",
        body => body,
    };
    schema.check(body).map_err(|invalid| match invalid {
        Invalid::NotJson => error(bad, "invalid_json", "This is not valid JSON"),
        Invalid::Problems(problems) => {
            let message = "The input does not match what this endpoint accepts";
            let error =
                json!({ "code": "invalid_input", "message": message, "problems": problems });
            json_response(bad, json!({ "error": error }).to_string())
        }
    })
}

/// What the caller gets. The worker may be under an attacker's control, so this
/// is the check that counts.
fn output(schema: Option<&Schema>, output: &str) -> std::result::Result<String, String> {
    match schema {
        None if output.trim() == "null" => Ok("null".into()),
        None => Err("returned something, but has no \"output\" schema".into()),
        Some(schema) => schema.check(output.as_bytes()).map_err(|invalid| {
            let invalid = printable(&invalid.to_string());
            format!("returned something that its \"output\" schema does not allow:\n    {invalid}")
        }),
    }
}

async fn call(endpoints: &Endpoints, index: usize, way: Way, request: Request) -> Response<Body> {
    let endpoint = &endpoints.app.endpoints[index];
    let query = request.uri().query().unwrap_or_default().to_string();
    let body = match body(request, way, endpoint.limits.body_kb).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let input = match input(endpoint, way, &query, &body) {
        Ok(input) => RawValue::from_string(input).expect("was just written"),
        Err(response) => return response,
    };
    drop(body);
    let name = &endpoint.name;
    let until = Instant::now() + QUEUE_TIME;
    let called = match endpoints.gates[index].enter(until).await {
        Some(permit) => {
            let terms = endpoint.terms();
            let call = (endpoints.program).call(name, index, input, terms, Some(permit), until);
            call.await
        }
        None => Err(Failure::Busy),
    };
    let failure = match called {
        Ok(returned) => match output(endpoint.output.as_ref(), returned.get()) {
            Ok(output) => return json_response(StatusCode::OK, output),
            Err(problem) => Failure::Output(problem),
        },
        Err(Failure::Declared(code)) => match endpoint.errors.get(&code) {
            // Expected, so it is not logged.
            Some(declared) => {
                let status = StatusCode::from_u16(declared.status).expect("was checked");
                return error(status, &code, &declared.message);
            }
            None => Failure::Error("the worker sent an error that is not declared".into()),
        },
        Err(failure) => failure,
    };
    // The log gets the reason, and the client only an outline.
    eprintln!("{name} {failure}");
    let internal = StatusCode::INTERNAL_SERVER_ERROR;
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let (status, code, message) = match failure {
        Failure::Busy => (unavailable, "busy", "The server is busy. Try again soon"),
        Failure::Stopped => (unavailable, "stopped", "The request could not be finished"),
        Failure::Time => (
            StatusCode::GATEWAY_TIMEOUT,
            "time_limit",
            "This took too long",
        ),
        Failure::Memory => (internal, "memory_limit", "This needed too much memory"),
        Failure::Error(_) | Failure::Output(_) | Failure::Declared(_) => {
            (internal, "internal", "Internal error")
        }
    };
    let mut response = error(status, code, message);
    if status == unavailable {
        let retry = HeaderValue::from_static("1");
        response.headers_mut().insert(header::RETRY_AFTER, retry);
    }
    response
        .extensions_mut()
        .insert(Detail(failure.to_string()));
    response
}
