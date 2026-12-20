//! HTTP in front of the static files and endpoints. Phase 05 makes this ready
//! for the open internet.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_bundle::{AUTH_STYLE, Bundle, SCREENSHOTS};
use app_data::{Folder, Migration};
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Method, Response, StatusCode};
use hyper::body::Body as _;
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::Semaphore;

use crate::address::{Address, Foreign};
use crate::app::{App, Endpoint};
use crate::auth::agents::{MCP, is_agent_path};
use crate::auth::{Auth, Identity, Need, admit};
use crate::client::Proxies;
use crate::connection::{self, Limits};
use crate::database::{self, Queries};
use crate::env::Env;
use crate::fetch::{Fetcher, Outside};
use crate::log::{self, Level, log, log_warn};
use crate::mail::Mail;
use crate::pool::{Answer, Options, QUEUE_TIME, Rules};
use crate::program::{Failure, Passed, Program};
use crate::queue::Gate;
use crate::rate::{Rates, network};
use crate::request::Way as Using;
use crate::request::{self, Kind, RequestId};
use crate::room::Room;
use crate::schema::{Invalid, Schema};
use crate::settings::{Declared, Settings};
use crate::site::Site;
use crate::telemetry;
use crate::text::printable;
use crate::theme;
use crate::{DATA_DIR, Result, query};
use app_data::telemetry::PAGE_VIEWS;
use http_body_util::{BodyExt, Limited};

/// Where pages record the metrics that are theirs to record.
const TRACK: &str = "/_app/track";
/// How often one client can, in a minute.
const TRACKS: u32 = 120;
/// Followed by the name of an endpoint. Our own client uses this, so that pages do
/// not have to contain a list of all endpoints.
const CALL: &str = "/_app/call/";
/// Whether this process answers, and whether it can run endpoints.
const HEALTH: &str = "/_app/health";
const READY: &str = "/_app/ready";
/// The header that carries the ID of the request in each answer.
pub const REQUEST_ID: &str = "x-request-id";
const MINUTE: Duration = Duration::from_secs(60);
const BODY_TIME: Duration = Duration::from_secs(10);
/// Bytes of input that all calls together can hold.
const MAX_BODIES: usize = 256 * 1024 * 1024;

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
    rates: Rates,
    /// When the log last said that clients of an endpoint went over its limit.
    warned: Vec<Mutex<Option<Instant>>>,
    pub(crate) bodies: Arc<Semaphore>,
    queries: Arc<Queries>,
    settings: Arc<Settings>,
    pub(crate) theme: Arc<theme::Served>,
    /// Of the app's landing page, light and dark, if the project has them.
    pub(crate) pictures: [Option<Bytes>; 2],
    pub(crate) auth: Auth,
}

impl Endpoints {
    /// What endpoints `fetch` comes from `outside`. `env` adds to the values in
    /// the environment. `need` says what happens if a provider lacks its credentials. Migrations of the app run on what is in `data`, once
    /// all else has been checked.
    pub async fn start(
        bundle: &Bundle,
        options: &Options,
        outside: Outside,
        env: &HashMap<String, String>,
        data: Option<&Folder>,
        mail: Mail,
        need: Need,
    ) -> Result<Self> {
        let migrations = crate::migrations(bundle)?;
        let more = env;
        let style = bundle.get(AUTH_STYLE).map_err(|error| error.to_string())?;
        let style = String::from_utf8_lossy(&style.unwrap_or_default()).into_owned();
        let (mut own_queries, mut own_settings, mut own_auth) = (None, None, None);
        let mut own_theme = None;
        let rules = |app: &App| {
            let env = Env::read(&app.env, env, |name| std::env::var_os(name))?;
            if let Some(problem) = mail.check(app)? {
                log_warn!("{problem}");
            }
            migrate(data, &migrations, &app.version)?;
            let declared = Declared::of(app);
            if let Some(data) = data.filter(|_| {
                !declared.is_empty() || !app.roles.is_empty() || !app.metrics.is_empty()
            }) {
                data.claim()?;
            }
            let agent = format!("{}/{}", app.name, app.version);
            let fetcher = Arc::new(Fetcher::new(app.fetch.allow.clone(), agent, outside));
            // Documents of agents come from the same place as what endpoints fetch.
            let auth = Auth::start(app, &style, data, mail, more, need, fetcher.clone())?;
            own_auth = Some(auth);
            let settings = Settings::start(declared, &env.json, data)?;
            let values = settings.values().clone();
            own_settings = Some(settings);
            own_theme = Some(theme::Served::start(data, &style)?);
            let queries = Arc::new(Queries::start(data, &app.endpoints)?);
            own_queries = Some(queries.clone());
            let answer: Answer = Arc::new(move |caller, question| {
                let (fetcher, queries) = (fetcher.clone(), queries.clone());
                Box::pin(async move {
                    match serde_json::from_str(&question) {
                        Ok(Question::Fetch(question)) => fetcher.answer(question.get()).await,
                        Ok(Question::Db(asked)) => {
                            queries.answer(caller, asked, question.len()).await
                        }
                        Err(_) => database::refusal("the server does not know this request"),
                    }
                })
            });
            let answer = Some(answer);
            Ok(Rules {
                answer,
                env,
                values,
            })
        };
        let picture = |name: &str| {
            let found = bundle.get(&format!("{SCREENSHOTS}{name}"));
            found.map_err(|error| error.to_string())
        };
        let pictures = [picture("light.png")?, picture("dark.png")?];
        let (app, program) = Program::start(bundle, options, App::parse, rules).await?;
        // One that hangs must not take every runtime.
        let half = (options.runtimes() / 2).max(1);
        let gate = |endpoint: &Endpoint| Gate::new(endpoint.limits.at_once.unwrap_or(half));
        let gates = app.endpoints.iter().map(gate).collect();
        let warned = app.endpoints.iter().map(|_| Mutex::default()).collect();
        Ok(Self {
            app,
            program,
            gates,
            rates: Rates::new(),
            warned,
            bodies: Arc::new(Semaphore::new(MAX_BODIES)),
            queries: own_queries.expect("the rules have made them"),
            settings: own_settings.expect("the rules have made them"),
            theme: own_theme.expect("the rules have made it"),
            pictures,
            auth: own_auth.expect("the rules have made it"),
        })
    }

    pub fn queries(&self) -> &Arc<Queries> {
        &self.queries
    }

    pub fn settings(&self) -> &Arc<Settings> {
        &self.settings
    }

    pub fn app(&self) -> &App {
        &self.app
    }
}

/// What a worker asks for during a call.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Question {
    Fetch(Box<RawValue>),
    Db(database::Question),
}

/// Without a data folder, an app can have no migrations.
pub fn needs_no_data(migrations: &[Migration]) -> Result<()> {
    match migrations {
        [] => Ok(()),
        _ => Err(needs_data()),
    }
}

pub fn needs_data() -> String {
    format!("the app stores data, so set {DATA_DIR} to a folder for it, such as /var/lib/my-app")
}

fn migrate(data: Option<&Folder>, migrations: &[Migration], version: &str) -> Result<()> {
    let Some(data) = data else {
        return needs_no_data(migrations);
    };
    let count = data.migrate(migrations, version, |step| log!("{step}"))?;
    if count > 0 {
        log!("the database is up to date. New migrations: {count}");
    }
    Ok(())
}

/// The two halves of an app. Development replaces them separately.
#[derive(Clone)]
pub struct Server {
    pub(crate) endpoints: Arc<Endpoints>,
    site: Arc<Site>,
    pub(crate) address: Arc<Address>,
    proxies: Proxies,
    /// Part of every answer, unless it has its own.
    pub(crate) headers: Arc<HeaderMap>,
}

/// Comes with the response of a call that recorded metrics, for tests. It is not
/// part of what is sent.
#[derive(Clone)]
pub struct Tracked(pub Vec<crate::metrics::Event>);

/// Comes with a response when a call failed, and says why. It is not part of
/// what is sent, since it can contain data or hints for attackers.
#[derive(Clone)]
pub struct Detail(pub String);

/// Runs until the process is asked to stop.
pub async fn serve(listener: tokio::net::TcpListener, server: Server) {
    let (stop, stopping) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        asked_to_stop().await;
        let _ = stop.send(true);
    });
    let answer = move |request, peer| {
        let server = server.clone();
        async move { server.answer(request, Some(peer)).await }
    };
    connection::serve(listener, Limits::for_this_system(), stopping, answer).await;
}

pub(crate) async fn asked_to_stop() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("can listen for signals");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

/// With the ID of the request, which whoever reports the problem can give.
pub fn error(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    let error = json!({ "code": code, "message": message });
    json_response(status, with_request(error).to_string())
}

fn with_request(mut error: serde_json::Value) -> serde_json::Value {
    if let Some(code) = error["code"].as_str() {
        request::note(|facts| facts.error = Some(code.into()));
    }
    if let Some(id) = request::id() {
        error["requestId"] = id.to_string().into();
    }
    json!({ "error": error })
}

pub fn json_response(status: StatusCode, body: String) -> Response<Body> {
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    let json = HeaderValue::from_static("application/json");
    headers.insert(header::CONTENT_TYPE, json);
    // Answers can depend on the user.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

impl Server {
    /// `site` holds the static files.
    pub fn new(
        endpoints: Arc<Endpoints>,
        site: Arc<Bundle>,
        address: Arc<Address>,
        proxies: Proxies,
    ) -> Self {
        let headers = endpoints.app.browser.headers(&address).into();
        let site = Site::new(site, &endpoints.program.env().public).into();
        Self {
            endpoints,
            site,
            address,
            proxies,
            headers,
        }
    }

    pub fn app(&self) -> &App {
        &self.endpoints.app
    }

    /// Changes with what browsers get, and only then.
    pub fn site_id(&self) -> &str {
        self.site.id()
    }

    /// `peer` is where the request came from. Without it, there are no rate limits.
    pub async fn answer(&self, request: Request, peer: Option<IpAddr>) -> Response<Body> {
        let id = RequestId::new();
        let started = Instant::now();
        let method = request.method().to_string();
        let path = request.uri().path().to_string();
        let headers = request.headers();
        let bytes_in = headers.get(header::CONTENT_LENGTH);
        let bytes_in = bytes_in.and_then(|value| value.to_str().ok()?.parse().ok());
        // Only one that we trust can say what it calls the request.
        let proxy_id = headers
            .get(REQUEST_ID)
            .filter(|_| peer.is_some_and(|peer| self.proxies.trusts(peer)));
        let proxy_id = proxy_id.and_then(|value| value.to_str().ok());
        let proxy_id = proxy_id.map(|value| app_data::telemetry::cut(value, 100).to_string());
        let (mut response, facts) = request::within(id, self.answer_as(request, peer)).await;
        // What a call recorded counts once it has succeeded.
        if response.status().as_u16() < 400 && facts.error.is_none() {
            let declared = &self.endpoints.app.metrics;
            let events: Vec<_> = facts
                .tracked
                .iter()
                .filter_map(|raw| crate::metrics::accept(declared, raw))
                .collect();
            if !events.is_empty() {
                crate::metrics::add(&events);
                response.extensions_mut().insert(Tracked(events));
            }
        }
        record(
            id, started, method, path, bytes_in, &response, facts, proxy_id,
        );
        let id = HeaderValue::from_str(&id.to_string()).expect("is ASCII");
        response.headers_mut().insert(REQUEST_ID, id);
        response
    }

    async fn answer_as(&self, request: Request, peer: Option<IpAddr>) -> Response<Body> {
        let mut response = match self.address.check(&request) {
            // Whoever watches the server asks at its own address, not the public one.
            _ if [HEALTH, READY].contains(&request.uri().path()) => {
                let is_ready = request.uri().path() == READY;
                state(self, request.method().clone(), is_ready).await
            }
            Ok(()) => {
                let client = peer.and_then(|peer| self.client(peer, request.headers()));
                route(self, request, client).await
            }
            Err(foreign) => refuse(&self.address, foreign),
        };
        let headers = response.headers_mut();
        for (name, value) in self.headers.iter() {
            if !headers.contains_key(name) {
                headers.insert(name, value.clone());
            }
        }
        response
    }

    /// `None` if we cannot know. Counting all of them as one would let a single
    /// client use up the limits of everyone.
    fn client(&self, peer: IpAddr, headers: &HeaderMap) -> Option<IpAddr> {
        let client = self.proxies.client(peer, headers);
        if client.is_none() && *self.address == Address::Local {
            // Someone tries the app, and there is no proxy.
            return Some(peer);
        }
        if client.is_none() {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| {
                log_warn!(
                    "the proxy does not say who its visitors are, so there are no rate limits for them. It must set the X-Forwarded-For header"
                );
            });
        }
        client
    }
}

/// A page says that something happened. Anyone can send this, so it can only be
/// what the app declares for pages, once and without labels.
async fn track(server: &Server, request: Request, client: Option<IpAddr>) -> Response<Body> {
    if request.method() != Method::POST {
        return wrong_method("POST");
    }
    let endpoints = &server.endpoints;
    if let Some(client) = client {
        let key = (network(client), "track");
        if endpoints.rates.count(key, TRACKS, MINUTE).is_err() {
            return error(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many",
                "Too many. Try again later",
            );
        }
    }
    let body = Limited::new(request.into_body(), 1024).collect();
    let body = match tokio::time::timeout(BODY_TIME, body).await {
        Ok(Ok(body)) => body.to_bytes(),
        _ => return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "Send a name"),
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Tracked {
        name: String,
    }
    let from_page = |name: &str| {
        let metric = endpoints.app.metrics.get(name);
        metric.is_some_and(|metric| metric.from.is_some())
    };
    match serde_json::from_slice::<Tracked>(&body) {
        Ok(Tracked { name }) if from_page(&name) => {
            crate::metrics::add(&[crate::metrics::Event {
                name,
                value: 1,
                labels: Default::default(),
            }]);
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NO_CONTENT;
            response
        }
        _ => {
            let message = "Pages can only record metrics that the app declares with from: \"page\"";
            error(StatusCode::BAD_REQUEST, "invalid", message)
        }
    }
}

/// The request's row in the telemetry. `name` is the path, unless the facts name
/// an endpoint.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record(
    id: RequestId,
    started: Instant,
    method: String,
    path: String,
    bytes_in: Option<i64>,
    response: &Response<Body>,
    facts: request::Facts,
    proxy_id: Option<String>,
) {
    let status = response.status().as_u16();
    if let Some(kind) = facts.kind {
        // Files that work are many, and only counted.
        let store = kind != Kind::File || status >= 400;
        let request = app_data::telemetry::Request {
            id: id.number() as i64,
            kind,
            name: facts.name.unwrap_or(path),
            method,
            status,
            error: facts.error,
            took_us: started.elapsed().as_micros() as i64,
            queued_us: (kind == Kind::Endpoint).then_some(facts.queued.as_micros() as i64),
            writing_us: (kind == Kind::Endpoint)
                .then(|| facts.writing.load(Ordering::Relaxed) as i64),
            memory: facts.memory.map(|bytes| bytes as i64),
            bytes_in,
            bytes_out: response
                .body()
                .size_hint()
                .exact()
                .map(|bytes| bytes as i64),
            user: facts.user,
            way: facts.way,
            proxy_id,
            grant: facts.grant,
        };
        telemetry::request(request, store);
    }
}

/// For whatever restarts the server, or sends it requests only while it works.
async fn state(server: &Server, method: Method, asks_workers: bool) -> Response<Body> {
    if !matches!(method, Method::GET | Method::HEAD) {
        return wrong_method("GET, HEAD");
    }
    if asks_workers && !server.endpoints.program.is_ready().await {
        let message = "No worker can take calls";
        return error(StatusCode::SERVICE_UNAVAILABLE, "not_ready", message);
    }
    json_response(StatusCode::OK, json!({ "ok": true }).to_string())
}

pub fn wrong_origin() -> Response<Body> {
    let message = "Pages of other sites cannot do this";
    error(StatusCode::FORBIDDEN, "wrong_origin", message)
}

pub fn not_found() -> Response<Body> {
    error(StatusCode::NOT_FOUND, "not_found", "There is nothing here")
}

fn refuse(address: &Address, foreign: Foreign) -> Response<Body> {
    // Programs that try every address on the internet would fill the log.
    static FIRST: std::sync::Once = std::sync::Once::new();
    if foreign == Foreign::Host {
        FIRST.call_once(|| {
            log_warn!(
                "refused a request for another host name. The app answers only at {}. A proxy must pass on the Host header, and add the client to X-Forwarded-For. Later ones are not logged",
                match address {
                    Address::Local => "localhost, until PUBLIC_URL is set".into(),
                    Address::Public(url) => url.to_string(),
                }
            );
        });
    }
    match foreign {
        Foreign::Host => {
            let message = "The app does not answer at this address";
            error(StatusCode::FORBIDDEN, "wrong_host", message)
        }
        Foreign::Site => wrong_origin(),
    }
}

async fn route(server: &Server, request: Request, client: Option<IpAddr>) -> Response<Body> {
    let path = request.uri().path();
    // Changed below for endpoints.
    let kind = match path.starts_with("/auth/") || is_agent_path(path) {
        true => Kind::Page,
        false => Kind::File,
    };
    request::note(|facts| facts.kind = Some(kind));
    if path.starts_with("/auth/") {
        let (request, body) = request.into_parts();
        return server.auth_page(&request, body, client).await;
    }
    if path == MCP {
        return server.mcp(request).await;
    }
    if is_agent_path(path) {
        let (request, body) = request.into_parts();
        return server.agent_page(&request, body).await;
    }
    if path == TRACK {
        return track(server, request, client).await;
    }
    if let Some(name) = path.strip_prefix(CALL) {
        let endpoints = &server.endpoints;
        let mut list = endpoints.app.endpoints.iter();
        let Some(index) = list.position(|endpoint| endpoint.name == name) else {
            let message = "There is no endpoint with this name";
            return error(StatusCode::NOT_FOUND, "not_found", message);
        };
        return match *request.method() {
            Method::POST => call(server, index, Way::Name, request, client).await,
            _ => wrong_method("POST"),
        };
    }
    let theme = &server.endpoints.theme;
    if let Some(response) = theme.respond(path, request.method(), request.headers()) {
        return response;
    }
    let mut methods = Vec::new();
    for (index, endpoint) in server.endpoints.app.endpoints.iter().enumerate() {
        if endpoint.path == path {
            if endpoint.method == request.method().as_str() {
                return call(server, index, Way::Path, request, client).await;
            }
            methods.push(endpoint.method.as_str());
        }
    }
    if !methods.is_empty() {
        return wrong_method(&methods.join(", "));
    }

    let headers = request.headers();
    let file = server.site.find(path).or_else(|| {
        // An address inside the front end, which shows the right view itself.
        let wants_page = headers
            .get(header::ACCEPT)
            .and_then(|accept| accept.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html"));
        let is_own = path.starts_with("/_app/");
        (wants_page && !is_own).then(|| server.site.page())?
    });
    let Some(file) = file else {
        return not_found();
    };
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return wrong_method("GET, HEAD");
    }
    let response = server.site.respond(&file, request.method(), headers);
    // Also one that the browser still had. Errors keep their path.
    let is_page = file.ends_with(".html")
        && request.method() == Method::GET
        && matches!(response.status(), StatusCode::OK | StatusCode::NOT_MODIFIED);
    if is_page {
        request::note(|facts| facts.name = Some(PAGE_VIEWS.into()));
    }
    response
}

pub fn wrong_method(allowed: &str) -> Response<Body> {
    let message = format!("Use {allowed}");
    let mut response = error(StatusCode::METHOD_NOT_ALLOWED, "wrong_method", &message);
    let allowed = HeaderValue::from_str(allowed).expect("is a list of methods");
    response.headers_mut().insert(header::ALLOW, allowed);
    response
}

pub fn busy() -> Response<Body> {
    let message = "The server is busy. Try again soon";
    let mut response = error(StatusCode::SERVICE_UNAVAILABLE, "busy", message);
    let retry = HeaderValue::from_static("1");
    response.headers_mut().insert(header::RETRY_AFTER, retry);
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
    room: &mut Room,
) -> std::result::Result<Vec<u8>, Response<Body>> {
    let is_json = is_json(request.headers());
    let body = read(request.into_body(), most_kb, room).await?;
    // Other sites can make a browser send a form or plain text here without
    // asking, but not this type.
    if !is_json && (way == Way::Name || !body.is_empty()) {
        let status = StatusCode::UNSUPPORTED_MEDIA_TYPE;
        let message = "Send JSON, with the content type application/json";
        return Err(error(status, "not_json", message));
    }
    Ok(body)
}

/// Not all bodies come to an end, or soon.
pub async fn read(
    mut rest: Body,
    most_kb: usize,
    room: &mut Room,
) -> std::result::Result<Vec<u8>, Response<Body>> {
    let too_large = || {
        let message = format!("The request is larger than {most_kb} kB");
        error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &message)
    };
    let most = most_kb * 1024;
    if rest.size_hint().lower() > most as u64 {
        return Err(too_large());
    }
    // No more than this will come.
    let end = (rest.size_hint().upper()).map_or(most, |upper| most.min(upper as usize));
    let reading = async {
        let mut body: Vec<u8> = Vec::new();
        while let Some(frame) = rest.frame().await {
            let Ok(frame) = frame else {
                let message = "The request was cut off";
                return Err(error(StatusCode::BAD_REQUEST, "cut_off", message));
            };
            let Ok(data) = frame.into_data() else {
                continue;
            };
            if body.len() + data.len() > most {
                return Err(too_large());
            }
            let (needed, has) = (body.len() + data.len(), body.capacity());
            if needed > has {
                // Counts what the buffer takes, not only what is in it.
                let size = needed.max((has * 2).min(end));
                if !room.take(size - has) {
                    return Err(busy());
                }
                body.reserve_exact(size - body.len());
            }
            body.extend_from_slice(&data);
        }
        Ok(body)
    };
    let body = tokio::time::timeout(BODY_TIME, reading).await;
    body.unwrap_or_else(|_| {
        let message = "The request took too long to arrive";
        Err(error(StatusCode::REQUEST_TIMEOUT, "too_slow", message))
    })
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
            json_response(bad, with_request(error).to_string())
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

/// Says how long to wait, if `client` calls too often.
fn too_many(endpoints: &Endpoints, index: usize, client: IpAddr) -> Option<Response<Body>> {
    let endpoint = &endpoints.app.endpoints[index];
    let most = endpoint.limits.per_minute;
    let key = (network(client), index);
    let wait = endpoints.rates.count(key, most, MINUTE).err()?;
    let mut warned = endpoints.warned[index].lock().expect("nothing panics");
    if warned.is_none_or(|at| at.elapsed() > MINUTE) {
        *warned = Some(Instant::now());
        let name = &endpoint.name;
        log_warn!("{name} refused a client that called more than {most} times a minute");
    }
    let seconds = wait.as_secs_f64().ceil();
    let message = format!("Too many calls. Try again in {seconds} s");
    let mut response = error(StatusCode::TOO_MANY_REQUESTS, "too_many", &message);
    let retry = HeaderValue::from(seconds as u64);
    response.headers_mut().insert(header::RETRY_AFTER, retry);
    Some(response)
}

async fn call(
    server: &Server,
    index: usize,
    way: Way,
    request: Request,
    client: Option<IpAddr>,
) -> Response<Body> {
    let endpoints = &server.endpoints;
    let name = endpoints.app.endpoints[index].name.clone();
    request::note(|facts| (facts.kind, facts.name) = (Some(Kind::Endpoint), Some(name)));
    // Before anything that costs more.
    if let Some(refusal) = client.and_then(|client| too_many(endpoints, index, client)) {
        return refusal;
    }
    let endpoint = &endpoints.app.endpoints[index];
    let caller = match server.caller(request.method(), request.headers()) {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    let (access, scope) = (&endpoint.access, endpoint.scope.as_deref());
    let caller = match admit(access, scope, &endpoints.app.roles, caller) {
        Ok(caller) => caller,
        Err(refusal) => return refusal.response(),
    };
    let query = request.uri().query().unwrap_or_default().to_string();
    // Held until the call is over, since a copy of the input waits with it.
    let mut room = Room::new(&endpoints.bodies);
    let body = match body(request, way, endpoint.limits.body_kb, &mut room).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let input = match input(endpoint, way, &query, &body) {
        Ok(input) => RawValue::from_string(input).expect("was just written"),
        Err(response) => return response,
    };
    drop(body);
    run(endpoints, index, caller, input).await
}

/// A call from the admin dashboard, as `caller` or a visitor, with the input as
/// JSON. Only the limits per client do not apply, since the dashboard is not one.
pub(crate) async fn call_from_admin(
    endpoints: &Endpoints,
    index: usize,
    caller: Option<Identity>,
    body: &[u8],
) -> Response<Body> {
    let endpoint = &endpoints.app.endpoints[index];
    request::note(|facts| {
        facts.kind = Some(Kind::Endpoint);
        facts.name = Some(endpoint.name.clone());
        facts.user = caller.as_ref().map(|caller| caller.user.id.clone());
        facts.way = Some(Using::Admin);
    });
    let (access, scope) = (&endpoint.access, endpoint.scope.as_deref());
    let caller = match admit(access, scope, &endpoints.app.roles, caller) {
        Ok(caller) => caller,
        Err(refusal) => return refusal.response(),
    };
    let most_kb = endpoint.limits.body_kb;
    if body.len() > most_kb * 1024 {
        let message = format!("The request is larger than {most_kb} kB");
        return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &message);
    }
    let input = match input(endpoint, Way::Name, "", body) {
        Ok(input) => RawValue::from_string(input).expect("was just written"),
        Err(response) => return response,
    };
    run(endpoints, index, caller, input).await
}

/// Calls an agent can make in a minute with one grant, whatever the endpoints allow.
pub(crate) const AGENT_PER_MINUTE: u32 = 120;

impl Endpoints {
    /// Counts a call of an agent with this grant, or says why it must wait. Limits
    /// count for each grant, not each network.
    pub(crate) fn agent_limit(&self, index: usize, grant: &str) -> std::result::Result<(), String> {
        let endpoint = &self.app.endpoints[index];
        let wait = |wait: Duration| {
            let seconds = wait.as_secs_f64().ceil();
            format!("Too many calls. Try again in {seconds} s")
        };
        let all = self.rates.count(("agent", grant), AGENT_PER_MINUTE, MINUTE);
        let all = all.map_err(wait)?;
        let most = endpoint.limits.per_minute;
        if let Err(waiting) = self.rates.count(("agent", grant, index), most, MINUTE) {
            self.rates.give_back(all);
            return Err(wait(waiting));
        }
        Ok(())
    }
}

/// A call of an agent, with the tool's arguments as JSON. Who may call was checked.
pub(crate) async fn call_from_agent(
    endpoints: &Endpoints,
    index: usize,
    caller: Identity,
    body: &[u8],
) -> Response<Body> {
    let endpoint = &endpoints.app.endpoints[index];
    let (access, scope) = (&endpoint.access, endpoint.scope.as_deref());
    let caller = match admit(access, scope, &endpoints.app.roles, Some(caller)) {
        Ok(caller) => caller,
        Err(refusal) => return refusal.response(),
    };
    let most_kb = endpoint.limits.body_kb;
    if body.len() > most_kb * 1024 {
        let message = format!("The input is larger than {most_kb} kB");
        return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &message);
    }
    let input = match input(endpoint, Way::Name, "", body) {
        Ok(input) => RawValue::from_string(input).expect("was just written"),
        Err(response) => return response,
    };
    run(endpoints, index, caller, input).await
}

/// Runs a call that has been let in, with input that has been checked.
async fn run(
    endpoints: &Endpoints,
    index: usize,
    caller: Option<Identity>,
    input: Box<RawValue>,
) -> Response<Body> {
    let endpoint = &endpoints.app.endpoints[index];
    let passed = Passed { input, caller };
    let name = &endpoint.name;
    let asked = Instant::now();
    let until = asked + QUEUE_TIME;
    let entered = endpoints.gates[index].enter(until).await;
    request::note(|facts| facts.queued += asked.elapsed());
    let called = match entered {
        Some(permit) => {
            let mut terms = endpoint.terms();
            terms.requests.fetch = !endpoints.app.fetch.allow.is_empty();
            let call = (endpoints.program).call(name, index, passed, terms, Some(permit), until);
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
    log::add_from(Level::Error, Some(name), &failure.to_string());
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
