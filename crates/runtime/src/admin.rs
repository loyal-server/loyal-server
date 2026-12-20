//! The admin dashboard: a static client and a JSON API, on a listener of its own,
//! which app code cannot reach. By default only this computer can connect, and
//! operators open it through an SSH tunnel.
//!
//! Who the admin of a request is, the [`Gate`] decides: passkeys and sessions in
//! the server that apps ship in. The development runtime has a gate of its own,
//! which lets the developer in.

mod active;
mod calling;
mod changing;
mod data;
mod mcp;
mod reading;
mod sign_in;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_data::Folder;
use app_data::admins::{Admin, Role};
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
use http_body_util::{BodyExt, Limited};
use serde_json::{Value, json};
use url::Url;

use axum::extract::Request;

use crate::Result;
use crate::address::Address;
use crate::connection::{self, Limits};
use crate::http::Endpoints;
use crate::http::{error, json_response, not_found, wrong_method};
use crate::log::log_error;
use crate::settings::Declared;
use crate::theme::{self, Theme};
use app_data::alerts::MOST_RULES;

pub use sign_in::{Passkeys, new_code};

/// Where the dashboard listens, such as `127.0.0.1:3001`, or `off`.
pub const ADMIN_ADDRESS: &str = "ADMIN_ADDRESS";
/// The dashboard's HTTPS address, for operators who expose it on purpose.
pub const ADMIN_URL: &str = "ADMIN_URL";
/// Such as `staging`. Shown on every screen.
pub const ENVIRONMENT_NAME: &str = "ENVIRONMENT_NAME";
pub const DEFAULT_ADDRESS: &str = "127.0.0.1:3001";

const API: &str = "/api/";
const BODY_KB: usize = 16;
const BODY_TIME: Duration = Duration::from_secs(10);
/// Only what the client is built from. Pages of the app can never run here.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
    connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const CARD: &str = "/api/card";

/// The client, as built from `admin/client`. A test keeps it up to date.
mod built {
    include!("../admin/built/files.rs");
}

/// What every screen shows.
#[derive(Clone, Debug)]
pub struct About {
    pub app: String,
    pub version: String,
    /// `None` is treated as production.
    pub environment: Option<String>,
}

impl About {
    /// Changes there ask for confirmation.
    pub fn is_production(&self) -> bool {
        self.environment
            .as_deref()
            .is_none_or(|name| name == "production")
    }
}

/// What changes need of the running app.
#[derive(Clone)]
pub struct Running {
    pub declared: Declared,
    pub roles: Vec<String>,
    /// For links to sign in.
    pub address: Address,
    /// Of the app, for links without `PUBLIC_URL`.
    pub port: u16,
    /// For calls.
    pub endpoints: Arc<Endpoints>,
}

/// Where the dashboard listens, and its public address, if it has one.
pub struct Place {
    pub address: Option<SocketAddr>,
    pub url: Option<Url>,
}

impl Place {
    pub fn parse(address: Option<&str>, url: Option<&str>) -> Result<Self> {
        let address = match address.unwrap_or_default() {
            "off" => None,
            "" => Some(DEFAULT_ADDRESS.parse().expect("is an address")),
            text => Some(text.parse().map_err(|_| {
                format!(
                    "{ADMIN_ADDRESS} must be an address and port, such as {DEFAULT_ADDRESS}, or off"
                )
            })?),
        };
        let url = match url.unwrap_or_default() {
            "" => None,
            text => {
                let url = Url::parse(text).ok().filter(|url| {
                    url.scheme() == "https" && url.host_str().is_some() && url.path() == "/"
                });
                let wrong = || {
                    format!(
                        "{ADMIN_URL} must be an HTTPS address without a path, such as https://admin.my-app.example"
                    )
                };
                Some(url.ok_or_else(wrong)?)
            }
        };
        Ok(Self { address, url })
    }
}

/// How the browser reached us, which decides the origin, the host that passkeys
/// belong to, and the cookie's name.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    /// Such as `http://localhost:3001`.
    pub origin: String,
    /// `None` where browsers have no passkeys, such as with `127.0.0.1`.
    pub rp_id: Option<String>,
    pub cookie: String,
    pub is_https: bool,
}

impl Site {
    /// `None` for any other name, such as one that a web page points here.
    fn of(headers: &HeaderMap, url: Option<&Url>) -> Option<Site> {
        let host = headers.get(header::HOST)?.to_str().ok()?;
        if let Some(url) = url {
            let own = match url.port() {
                Some(port) => format!("{}:{port}", url.host_str()?),
                None => url.host_str()?.to_string(),
            };
            if host.eq_ignore_ascii_case(&own) {
                return Some(Site {
                    origin: url.origin().ascii_serialization(),
                    rp_id: url.host_str().map(String::from),
                    cookie: "__Host-admin".into(),
                    is_https: true,
                });
            }
        }
        let (name, port) = match host.rsplit_once(':') {
            Some((name, port)) if !name.ends_with(':') => (name, Some(port)),
            _ => (host, None),
        };
        let port = match port {
            Some(port) => Some(port.parse::<u16>().ok()?),
            None => None,
        };
        let rp_id = match name.to_ascii_lowercase().as_str() {
            "localhost" => Some("localhost".to_string()),
            "127.0.0.1" | "[::1]" => None,
            _ => return None,
        };
        let name = rp_id.as_deref().unwrap_or(name);
        let (origin, cookie) = match port {
            Some(port) => (format!("http://{name}:{port}"), format!("admin-{port}")),
            None => (format!("http://{name}"), "admin".into()),
        };
        Some(Site {
            origin,
            rp_id,
            // All ports of a computer share cookies, and each tunnel has its own.
            cookie,
            is_https: false,
        })
    }

    /// The same page, on the name that has passkeys.
    fn on_localhost(&self) -> Option<String> {
        let port = self.origin.rsplit_once(':').map(|(_, port)| port);
        match (&self.rp_id, port) {
            (None, Some(port)) if port.parse::<u16>().is_ok() => {
                Some(format!("http://localhost:{port}"))
            }
            (None, _) => Some("http://localhost".into()),
            _ => None,
        }
    }

    pub fn cookie(&self, secret: &str) -> HeaderValue {
        let secure = if self.is_https { "; Secure" } else { "" };
        let text = format!(
            "{}={secret}; Path=/; HttpOnly; SameSite=Strict{secure}",
            self.cookie
        );
        HeaderValue::from_str(&text).expect("is plain text")
    }

    pub fn no_cookie(&self) -> HeaderValue {
        let secure = if self.is_https { "; Secure" } else { "" };
        let text = format!(
            "{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{secure}",
            self.cookie
        );
        HeaderValue::from_str(&text).expect("is plain text")
    }
}

/// A request to the API, once its host and origin were checked.
pub struct Asked {
    pub parts: Parts,
    pub site: Site,
    /// Empty for `GET`.
    pub body: Vec<u8>,
}

pub type Answer = std::result::Result<Response<Body>, Response<Body>>;
pub type Boxed<'a> = std::pin::Pin<Box<dyn Future<Output = Response<Body>> + Send + 'a>>;

/// The alerts that are firing.
fn firing(data: &Folder) -> Vec<app_data::alerts::Alert> {
    // Reading makes no file.
    let found = match data.has(app_data::ALERTS) {
        true => data.alerts().and_then(|alerts| alerts.alerts(MOST_RULES)),
        false => Ok(Vec::new()),
    };
    let mut found = found.unwrap_or_else(|problem| {
        log_error!("the dashboard cannot read the alerts: {problem}");
        Vec::new()
    });
    found.retain(|alert| alert.ended.is_none());
    found
}

/// Decides who the admin of a request is.
pub trait Gate: Send + Sync + 'static {
    /// `None` if nobody is signed in.
    fn admin(&self, asked: &Asked) -> std::result::Result<Option<Admin>, Response<Body>>;

    /// For the client: such as whether there is an admin yet.
    fn state(&self) -> Value;

    /// Requests below `/api/sign-in/`, and `/api/sign-out`.
    fn sign_in<'a>(&'a self, dashboard: &'a Dashboard, asked: Asked) -> Boxed<'a>;
}

pub struct Dashboard {
    /// Changes in development, with each version of the app.
    about: Mutex<About>,
    url: Option<Url>,
    gate: Box<dyn Gate>,
    /// Where the server records what happened.
    data: Option<Arc<Folder>>,
    /// Changes with each version of the app in development.
    running: Mutex<Option<Arc<Running>>>,
    /// In milliseconds since 1970.
    started: i64,
    /// Only in release builds of the server.
    updates: Option<Arc<crate::updates::Updates>>,
}

impl Dashboard {
    pub fn new(about: About, url: Option<Url>, gate: Box<dyn Gate>) -> Self {
        Self {
            about: about.into(),
            url,
            gate,
            data: None,
            running: Mutex::default(),
            started: crate::report::now(),
            updates: None,
        }
    }

    /// What the advisory file of the newest release says, shown to admins.
    pub fn with_updates(mut self, updates: Arc<crate::updates::Updates>) -> Self {
        self.updates = Some(updates);
        self
    }

    /// What the server records goes there.
    pub fn with_data(mut self, data: Arc<Folder>) -> Self {
        self.data = Some(data);
        self
    }

    pub fn set_running(&self, running: Running) {
        *self.running.lock().expect("nothing panics with it") = Some(running.into());
    }

    fn running(&self) -> Option<Arc<Running>> {
        self.running.lock().expect("nothing panics with it").clone()
    }

    pub fn about(&self) -> About {
        self.about.lock().expect("nothing panics with it").clone()
    }

    pub fn set_about(&self, about: About) {
        *self.about.lock().expect("nothing panics with it") = about;
    }

    /// As shown in browsers' lists of passkeys, which mix those of all servers
    /// on `localhost`.
    pub fn passkey_name(&self, admin: &str) -> String {
        let About {
            app, environment, ..
        } = &self.about();
        match environment {
            Some(environment) => format!("{admin} · {app} {environment}"),
            None => format!("{admin} · {app}"),
        }
    }

    pub async fn answer(&self, request: Request) -> Response<Body> {
        let mut response = self.answer_safely(request).await;
        let headers = response.headers_mut();
        for (name, value) in [
            (header::CONTENT_SECURITY_POLICY, POLICY),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                HeaderName::from_static("cross-origin-opener-policy"),
                "same-origin",
            ),
            (
                HeaderName::from_static("cross-origin-resource-policy"),
                "same-origin",
            ),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        headers
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("no-store"));
        response
    }

    async fn answer_safely(&self, request: Request) -> Response<Body> {
        let Some(site) = Site::of(request.headers(), self.url.as_ref()) else {
            // So that a web page cannot reach us by pointing its own name here.
            let message = "Open the dashboard at localhost, or at its own address";
            return error(StatusCode::MISDIRECTED_REQUEST, "wrong_host", message);
        };
        let path = request.uri().path().to_string();
        if !path.starts_with(API) {
            return self.file(&request, &site, &path);
        }
        let (parts, body) = request.into_parts();
        let asked = match self.asked(parts, body, site).await {
            Ok(asked) => asked,
            Err(response) => return response,
        };
        let path = asked.parts.uri.path();
        if path.starts_with("/api/sign-in/") || path == "/api/sign-out" {
            return self.gate.sign_in(self, asked).await;
        }
        self.api(asked).await.unwrap_or_else(|response| response)
    }

    /// Checks that a change comes from our own page.
    async fn asked(
        &self,
        parts: Parts,
        body: Body,
        site: Site,
    ) -> std::result::Result<Asked, Response<Body>> {
        if matches!(parts.method, Method::GET | Method::HEAD) {
            return Ok(Asked {
                parts,
                site,
                body: Vec::new(),
            });
        }
        // Other pages of this computer share our cookies, but not our origin.
        let origin = parts
            .headers
            .get(header::ORIGIN)
            .and_then(|origin| origin.to_str().ok());
        if origin != Some(site.origin.as_str()) {
            let message = "Changes must come from the dashboard's own page";
            return Err(error(StatusCode::FORBIDDEN, "wrong_origin", message));
        }
        let kind = parts.headers.get(header::CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        if !kind
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("application/json")
        {
            let status = StatusCode::UNSUPPORTED_MEDIA_TYPE;
            return Err(error(status, "not_json", "Send JSON"));
        }
        let most_kb = match parts.uri.path() {
            calling::CALL => calling::CALL_KB,
            // The logo is in it, as base64.
            changing::THEME_SET => changing::THEME_KB,
            _ => BODY_KB,
        };
        let reading = Limited::new(body, most_kb * 1024).collect();
        let body = match tokio::time::timeout(BODY_TIME, reading).await {
            Ok(Ok(body)) => body.to_bytes().to_vec(),
            Ok(Err(_)) => {
                let message = format!("The request is larger than {most_kb} kB");
                return Err(error(StatusCode::PAYLOAD_TOO_LARGE, "too_large", &message));
            }
            Err(_) => {
                let message = "The request took too long to arrive";
                return Err(error(StatusCode::REQUEST_TIMEOUT, "too_slow", message));
            }
        };
        Ok(Asked { parts, site, body })
    }

    /// The admin of the request, with at least `role`.
    pub fn admin(&self, asked: &Asked, role: Role) -> std::result::Result<Admin, Response<Body>> {
        // The operator's agent only reads, whoever made its token.
        if let Some(mcp::ByToken(admin)) = asked.parts.extensions.get() {
            if role > Role::Viewer {
                let message = "Tokens of the admin MCP only read";
                return Err(error(StatusCode::FORBIDDEN, "not_allowed", message));
            }
            return Ok(admin.clone());
        }
        let Some(admin) = self.gate.admin(asked)? else {
            let message = "Sign in first";
            return Err(error(StatusCode::UNAUTHORIZED, "sign_in_required", message));
        };
        if admin.role < role {
            let message = format!("This needs the role {}", role.name());
            return Err(error(StatusCode::FORBIDDEN, "not_allowed", &message));
        }
        Ok(admin)
    }

    async fn api(&self, asked: Asked) -> Answer {
        match asked.parts.uri.path() {
            "/api/state" => {
                if asked.parts.method != Method::GET {
                    return Err(wrong_method("GET"));
                }
                let admin = self.gate.admin(&asked)?;
                let about = self.about();
                // Only for admins, who can act on it.
                let news = match (&admin, &self.updates) {
                    (Some(_), Some(updates)) => updates.news(),
                    _ => None,
                };
                let logo = self.data.as_deref().is_some_and(Theme::has_logo);
                let state = json!({
                    "app": about.app,
                    "version": about.version,
                    "runtime": env!("CARGO_PKG_VERSION"),
                    "released": app_updates::RELEASED,
                    "news": news,
                    "environment": about.environment,
                    "production": about.is_production(),
                    "admin": admin,
                    "gate": self.gate.state(),
                    "logo": logo,
                    // How many rules fire, for the menu. Only admins may know.
                    "alerts": match (&admin, &self.data) {
                        (Some(_), Some(data)) => firing(data).len(),
                        _ => 0,
                    },
                });
                Ok(json_response(StatusCode::OK, state.to_string()))
            }
            path if changing::PREFIXES
                .iter()
                .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}/"))) =>
            {
                changing::answer(self, asked).await
            }
            path if path == data::PREFIX || path.starts_with("/api/data/") => {
                data::answer(self, asked).await
            }
            path if path == calling::LIST || path.starts_with("/api/endpoints/") => {
                calling::answer(self, asked).await
            }
            path if path == CARD || path.starts_with("/api/card/") => {
                if asked.parts.method != Method::GET {
                    return Err(wrong_method("GET"));
                }
                self.admin(&asked, Role::Viewer)?;
                self.card(path)
            }
            active::PATH => {
                if asked.parts.method != Method::GET {
                    return Err(wrong_method("GET"));
                }
                self.admin(&asked, Role::Viewer)?;
                let Some(data) = self.data.clone() else {
                    return Err(not_found());
                };
                let read = tokio::task::spawn_blocking(move || active::read(&data)).await;
                let found = read
                    .map_err(|error| error.to_string())
                    .and_then(|found| found);
                found
                    .map(|found| json_response(StatusCode::OK, found.to_string()))
                    .map_err(|problem| {
                        log_error!("the dashboard cannot read who is active: {problem}");
                        let status = StatusCode::INTERNAL_SERVER_ERROR;
                        error(status, "internal", "Internal error")
                    })
            }
            path if reading::PATHS.contains(&path) => {
                self.admin(&asked, Role::Viewer)?;
                let news = self.updates.as_ref().and_then(|updates| updates.news());
                let problems = news.map_or(0, |news| news.problems.len());
                reading::answer(self.data.clone(), asked, self.started, problems).await
            }
            _ => {
                // Nobody learns what there is before signing in.
                self.admin(&asked, Role::Viewer)?;
                Err(not_found())
            }
        }
    }

    /// What the overview shows of the app: where it is, its code, and pictures
    /// of its landing page.
    fn card(&self, path: &str) -> Answer {
        let Some(running) = self.running() else {
            let message = "The app is not running yet";
            return Err(error(StatusCode::SERVICE_UNAVAILABLE, "busy", message));
        };
        let pictures = ["light", "dark"]
            .into_iter()
            .zip(&running.endpoints.pictures);
        if path == CARD {
            let url = match &running.address {
                Address::Local => format!("http://localhost:{}/", running.port),
                Address::Public(url) => url.to_string(),
            };
            let card = json!({
                "url": url,
                "onThisComputer": running.address == Address::Local,
                "repository": running.endpoints.app().repository,
                "pictures": pictures
                    .filter_map(|(name, picture)| picture.as_ref().map(|_| name))
                    .collect::<Vec<_>>(),
            });
            return Ok(json_response(StatusCode::OK, card.to_string()));
        }
        for (name, picture) in pictures {
            if let Some(picture) = picture
                && path == format!("{CARD}/{name}.png")
            {
                let mut response = Response::new(Body::from(picture.clone()));
                let kind = HeaderValue::from_static("image/png");
                response.headers_mut().insert(header::CONTENT_TYPE, kind);
                return Ok(response);
            }
        }
        Err(not_found())
    }

    /// The client. Every page that is not a file is the same, which shows the
    /// screen for its path.
    fn file(&self, request: &Request, site: &Site, path: &str) -> Response<Body> {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return wrong_method("GET, HEAD");
        }
        let data = self.data.as_deref();
        if let Some(response) = theme::respond_now(data, path, request.method(), request.headers())
        {
            return response;
        }
        let found = built::FILES
            .iter()
            .find(|(name, _)| path.strip_prefix('/') == Some(name));
        let (name, bytes) = match found {
            Some(found) if found.0 != "index.html" => *found,
            _ if path.starts_with("/_app/") => return not_found(),
            _ => {
                // Passkeys need a name, not an address.
                if let Some(localhost) = site.on_localhost() {
                    let mut response = Response::new(Body::empty());
                    *response.status_mut() = StatusCode::TEMPORARY_REDIRECT;
                    let target = format!(
                        "{localhost}{}",
                        request
                            .uri()
                            .path_and_query()
                            .map_or("/", |path| path.as_str())
                    );
                    if let Ok(target) = HeaderValue::from_str(&target) {
                        response.headers_mut().insert(header::LOCATION, target);
                    }
                    return response;
                }
                *built::FILES
                    .iter()
                    .find(|(name, _)| *name == "index.html")
                    .expect("is built")
            }
        };
        let mut response = match *request.method() {
            Method::HEAD => Response::new(Body::empty()),
            _ => Response::new(Body::from(bytes)),
        };
        let kind = mime_guess::from_path(name).first_or_octet_stream();
        let kind = match kind.type_() {
            mime_guess::mime::TEXT | mime_guess::mime::APPLICATION
                if kind.essence_str() != "application/octet-stream" =>
            {
                format!("{}; charset=utf-8", kind.essence_str())
            }
            _ => kind.essence_str().to_string(),
        };
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_str(&kind).expect("is a type"),
        );
        if name.starts_with("_app/") {
            // Their names change with their content.
            let forever = HeaderValue::from_static("public, max-age=31536000, immutable");
            headers.insert(header::CACHE_CONTROL, forever);
        }
        response
    }
}

/// Runs until the process is asked to stop.
pub async fn serve(listener: tokio::net::TcpListener, dashboard: Arc<Dashboard>) {
    let (stop, stopping) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        crate::http::asked_to_stop().await;
        let _ = stop.send(true);
    });
    let answer = move |request: Request, _| {
        let dashboard = dashboard.clone();
        async move {
            match request.uri().path() == mcp::PATH {
                true => mcp::answer(dashboard, request).await,
                false => dashboard.answer(request).await,
            }
        }
    };
    let mut limits = Limits::for_this_system();
    // A few people at most.
    limits.most = limits.most.min(64);
    connection::serve(listener, limits, stopping, answer).await;
}

#[cfg(test)]
mod tests;
