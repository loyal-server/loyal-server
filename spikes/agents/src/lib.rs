//! Spike F: a fake app that lets its users connect agents. It is its own OAuth
//! server. Users, orders and grants live in memory.

pub mod clients;
pub mod grants;
mod pages;
mod signin;
pub mod tools;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::Value;

use clients::{Clients, host};
use grants::{Grants, Scopes};
use tools::{Caller, ENDPOINTS, SCOPES, Tools};

pub struct App {
    /// The public address, without a path.
    pub base: String,
    /// How long an access token lasts.
    pub token_life: Duration,
    pub clients: Clients,
    pub grants: Mutex<Grants>,
    /// What each user's role lets them do. Not in here means no account.
    pub users: Mutex<HashMap<String, Scopes>>,
    pub tools: Tools,
    sessions: Mutex<HashMap<String, String>>,
    waiting: Mutex<HashMap<String, signin::Waiting>>,
}

impl App {
    pub fn new(base: String, token_life: Duration, clients: Clients) -> Arc<Self> {
        let all: Scopes = SCOPES.iter().map(|(scope, ..)| scope.to_string()).collect();
        let users = ["sam", "alex"]
            .map(|user| (user.to_string(), all.clone()))
            .into();
        Arc::new(Self {
            base,
            token_life,
            clients,
            grants: Mutex::default(),
            users: Mutex::new(users),
            tools: Tools::default(),
            sessions: Mutex::default(),
            waiting: Mutex::default(),
        })
    }

    /// The address users give to their agent.
    pub fn resource(&self) -> String {
        format!("{}/mcp", self.base)
    }

    pub fn router(self: Arc<Self>) -> Router {
        // No sessions, so that every call is checked on its own and changes to a
        // grant apply at once.
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_allowed_hosts([host(&self.base)])
            .enforce_origin_validation();
        let tools = self.tools.clone();
        let mcp: StreamableHttpService<Tools, LocalSessionManager> =
            StreamableHttpService::new(move || Ok(tools.clone()), Default::default(), config);
        let mcp = Router::new()
            .route_service("/mcp", mcp)
            .layer(from_fn_with_state(self.clone(), gate));
        Router::new()
            .route(
                "/.well-known/oauth-protected-resource",
                get(signin::resource_metadata),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(signin::resource_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(signin::server_metadata),
            )
            .route("/authorize", get(signin::authorize))
            .route("/login", post(signin::login))
            .route("/consent", post(signin::consent))
            .route("/token", post(signin::token))
            .route("/revoke", post(signin::revoke))
            .route("/agents", get(signin::agents).post(signin::change_agent))
            .with_state(self)
            .merge(mcp)
    }
}

/// Checks every call before `rmcp` sees it. Clients only start a sign-in on an
/// HTTP 401 or 403, which a tool cannot send.
async fn gate(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, 1 << 20).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let calls = called_tools(&body);
    let caller = {
        let mut grants = app.grants.lock().unwrap();
        let grant = bearer(&parts.headers).and_then(|token| grants.check(token));
        let users = app.users.lock().unwrap();
        let Some((grant, role)) =
            grant.and_then(|grant| Some((users.get(&grant.user)?, grant)).map(|(a, b)| (b, a)))
        else {
            // The user can refuse any of these, so ask for all of them.
            let all = SCOPES.map(|(scope, ..)| scope).join(" ");
            let error = if parts.headers.contains_key(header::AUTHORIZATION) {
                r#"error="invalid_token", "#
            } else {
                ""
            };
            return challenge(&app, StatusCode::UNAUTHORIZED, error, &all);
        };
        for endpoint in ENDPOINTS
            .iter()
            .filter(|endpoint| calls.iter().any(|call| call == endpoint.name))
        {
            let granted = grant.scopes.contains(endpoint.scope);
            let possible = role.contains(endpoint.scope);
            grant.activity.push((
                endpoint.activity.into(),
                if granted && possible {
                    "Done"
                } else {
                    "Blocked: not allowed"
                },
            ));
            if !granted && possible {
                // Lists everything the user should end up with. Claude does not
                // reliably remember what it was given earlier.
                let mut scopes = grant.scopes.clone();
                scopes.insert(endpoint.scope.into());
                let scopes = scopes.into_iter().collect::<Vec<_>>().join(" ");
                return challenge(
                    &app,
                    StatusCode::FORBIDDEN,
                    r#"error="insufficient_scope", "#,
                    &scopes,
                );
            }
        }
        Caller {
            user: grant.user.clone(),
            scopes: grant.scopes.intersection(role).cloned().collect(),
        }
    };
    parts.extensions.insert(caller);
    next.run(Request::from_parts(parts, Body::from(body))).await
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (kind, token) = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .split_once(' ')?;
    kind.eq_ignore_ascii_case("bearer").then_some(token)
}

fn called_tools(body: &[u8]) -> Vec<String> {
    let messages = match serde_json::from_slice(body) {
        Ok(Value::Array(messages)) => messages,
        Ok(message) => vec![message],
        Err(_) => Vec::new(),
    };
    let calls = messages
        .iter()
        .filter(|message| message["method"] == "tools/call");
    calls
        .filter_map(|call| call["params"]["name"].as_str())
        .map(String::from)
        .collect()
}

fn challenge(app: &App, status: StatusCode, error: &str, scope: &str) -> Response {
    let metadata = format!("{}/.well-known/oauth-protected-resource/mcp", app.base);
    let value = format!(r#"Bearer {error}scope="{scope}", resource_metadata="{metadata}""#);
    (status, [(header::WWW_AUTHENTICATE, value)]).into_response()
}
