//! The OAuth server, the consent screen and the Connected agents page.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use serde_json::json;
use url::{Url, form_urlencoded};

use crate::clients::{Client, is_local};
use crate::grants::{Grant, Scopes, secret};
use crate::tools::SCOPES;
use crate::{App, pages};

/// A consent screen somebody is looking at.
pub struct Waiting {
    pub user: String,
    pub client: Client,
    pub redirect: String,
    state: Option<String>,
    challenge: String,
    /// What the screen offers. Nothing else can be granted through it.
    pub offered: Scopes,
    pub current: Scopes,
    made: Instant,
}

impl Waiting {
    pub fn local(&self) -> bool {
        Url::parse(&self.redirect).is_ok_and(|url| is_local(&url))
    }
}

struct Fields(Vec<(String, String)>);

impl Fields {
    fn parse(text: &str) -> Self {
        Self(
            form_urlencoded::parse(text.as_bytes())
                .into_owned()
                .collect(),
        )
    }

    fn all<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Nothing if it is there twice, since two readers could pick differently.
    fn one(&self, name: &str) -> Option<&str> {
        let mut found = self.all(name);
        found.next().filter(|_| found.next().is_none())
    }
}

pub async fn resource_metadata(State(app): State<Arc<App>>) -> Response {
    Json(json!({
        "resource": app.resource(),
        "authorization_servers": [app.base],
        "scopes_supported": SCOPES.map(|(scope, ..)| scope),
        "bearer_methods_supported": ["header"],
    }))
    .into_response()
}

pub async fn server_metadata(State(app): State<Arc<App>>) -> Response {
    let base = &app.base;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "revocation_endpoint": format!("{base}/revoke"),
        "scopes_supported": SCOPES.map(|(scope, ..)| scope),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        // Claude needs both of these to use its own client document.
        "token_endpoint_auth_methods_supported": ["none"],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

pub fn page(status: StatusCode, html: String, form_target: &str) -> Response {
    // Browsers apply `form-action` to the redirect after a form too, so the
    // agent's address has to be in it.
    let policy = format!(
        "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self' {form_target}"
    );
    let headers = [
        (header::CONTENT_SECURITY_POLICY, policy),
        (header::CACHE_CONTROL, "no-store".into()),
    ];
    (status, headers, Html(html)).into_response()
}

fn refuse(text: &str) -> Response {
    page(StatusCode::BAD_REQUEST, pages::problem(text), "")
}

fn user(app: &App, headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    let session = cookies
        .split("; ")
        .find_map(|cookie| cookie.strip_prefix("session="))?;
    app.sessions.lock().unwrap().get(session).cloned()
}

/// Sends the browser back to the agent. Only for addresses already checked.
fn send_back(app: &App, redirect: &str, state: Option<&str>, result: (&str, &str)) -> Response {
    let mut url = Url::parse(redirect).unwrap();
    url.query_pairs_mut()
        .append_pair(result.0, result.1)
        .append_pair("iss", &app.base);
    if let Some(state) = state {
        url.query_pairs_mut().append_pair("state", state);
    }
    (StatusCode::SEE_OTHER, [(header::LOCATION, url.to_string())]).into_response()
}

pub async fn authorize(
    State(app): State<Arc<App>>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let query = query.unwrap_or_default();
    // Sign in first, so that strangers cannot make the server fetch addresses.
    let Some(user) = user(&app, &headers) else {
        return page(StatusCode::OK, pages::login(&query), "");
    };
    let fields = Fields::parse(&query);

    // Until the agent and its address are known to be right, problems are shown
    // here. Sending the browser on would make this an open redirect.
    let (Some(id), Some(redirect)) = (fields.one("client_id"), fields.one("redirect_uri")) else {
        return refuse("The agent did not say who it is.");
    };
    let client = match app.clients.find(id).await {
        Ok(client) => client,
        Err(error) => return refuse(&error),
    };
    if !client.allows(redirect) {
        return refuse("The agent asked to be sent to an address it has not published.");
    }

    let state = fields.one("state");
    let fail = |error| send_back(&app, redirect, state, ("error", error));
    if fields.one("response_type") != Some("code") {
        return fail("unsupported_response_type");
    }
    let challenge = fields.one("code_challenge").filter(|text| text.len() == 43);
    let (Some(challenge), Some("S256")) = (challenge, fields.one("code_challenge_method")) else {
        return fail("invalid_request");
    };
    if fields.one("resource") != Some(&app.resource()) {
        return fail("invalid_target");
    }
    let role = app
        .users
        .lock()
        .unwrap()
        .get(&user)
        .cloned()
        .unwrap_or_default();
    let asked: Scopes = match fields.one("scope") {
        Some(text) => text.split(' ').map(String::from).collect(),
        None => role.clone(),
    };
    let current = app
        .grants
        .lock()
        .unwrap()
        .current(&user, id)
        .map(|grant| grant.scopes.clone())
        .unwrap_or_default();
    let offered: Scopes = asked
        .union(&current)
        .filter(|scope| role.contains(*scope))
        .cloned()
        .collect();
    if offered.is_empty() {
        return fail("invalid_scope");
    }

    let waiting = Waiting {
        user,
        client,
        redirect: redirect.into(),
        state: state.map(String::from),
        challenge: challenge.into(),
        offered,
        current,
        made: Instant::now(),
    };
    let key = secret();
    let target = Url::parse(redirect).unwrap().origin().ascii_serialization();
    let html = pages::consent(&key, &waiting);
    let mut all = app.waiting.lock().unwrap();
    all.retain(|_, waiting| waiting.made.elapsed() < Duration::from_secs(600));
    all.insert(key, waiting);
    page(StatusCode::OK, html, &target)
}

pub async fn login(State(app): State<Arc<App>>, body: String) -> Response {
    let fields = Fields::parse(&body);
    let user = fields.one("user").unwrap_or_default();
    if !app.users.lock().unwrap().contains_key(user) || fields.one("password") != Some("password") {
        return refuse("That name and password do not match.");
    }
    let session = secret();
    let cookie = format!("session={session}; HttpOnly; SameSite=Lax; Path=/");
    app.sessions.lock().unwrap().insert(session, user.into());
    let next = format!(
        "/authorize?{}",
        fields
            .one("next")
            .unwrap_or_default()
            .replace(['\r', '\n'], "")
    );
    (
        StatusCode::SEE_OTHER,
        [(header::SET_COOKIE, cookie), (header::LOCATION, next)],
    )
        .into_response()
}

pub async fn consent(State(app): State<Arc<App>>, headers: HeaderMap, body: String) -> Response {
    let fields = Fields::parse(&body);
    let user = user(&app, &headers);
    // The key is random, works once, and only for the user who was shown it.
    let waiting = {
        let mut all = app.waiting.lock().unwrap();
        let key = fields.one("key").unwrap_or_default();
        let own = all
            .get(key)
            .is_some_and(|waiting| Some(&waiting.user) == user.as_ref());
        own.then(|| all.remove(key)).flatten()
    };
    let Some(waiting) = waiting else {
        return refuse("This page has expired. Start again from your agent.");
    };
    let state = waiting.state.as_deref();
    let scopes: Scopes = fields
        .all("scope")
        .map(String::from)
        .filter(|scope| waiting.offered.contains(scope))
        .collect();
    if fields.one("choice") != Some("connect") || scopes.is_empty() {
        return send_back(&app, &waiting.redirect, state, ("error", "access_denied"));
    }
    let days = fields
        .one("days")
        .and_then(|days| days.parse().ok())
        .unwrap_or(90)
        .min(365);
    let grant = Grant {
        id: 0,
        user: waiting.user,
        client_id: waiting.client.client_id,
        client_name: waiting.client.client_name,
        scopes,
        ends: Instant::now() + Duration::from_secs(days * 24 * 3600),
        activity: Vec::new(),
    };
    let code = app
        .grants
        .lock()
        .unwrap()
        .allow(grant, &waiting.redirect, &waiting.challenge);
    send_back(&app, &waiting.redirect, state, ("code", &code))
}

pub async fn token(State(app): State<Arc<App>>, body: String) -> Response {
    let fields = Fields::parse(&body);
    let fail = |error: &str, text: &str| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": error, "error_description": text })),
        )
            .into_response()
    };
    if fields.0.iter().any(|(name, _)| name == "resource")
        && fields.one("resource") != Some(&app.resource())
    {
        return fail("invalid_target", "tokens are only for this app");
    }
    let get = |name| fields.one(name).unwrap_or_default();
    let mut grants = app.grants.lock().unwrap();
    let result = match get("grant_type") {
        "authorization_code" => {
            let (code, client, redirect) = (get("code"), get("client_id"), get("redirect_uri"));
            grants.use_code(code, client, redirect, get("code_verifier"), app.token_life)
        }
        "refresh_token" => {
            grants.use_refresh(get("refresh_token"), get("client_id"), app.token_life)
        }
        _ => return fail("unsupported_grant_type", ""),
    };
    match result {
        Ok((tokens, grant)) => {
            let answer = json!({
                "access_token": tokens.access,
                "refresh_token": tokens.refresh,
                "token_type": "Bearer",
                "expires_in": app.token_life.as_secs(),
                // May be less than the agent asked for.
                "scope": grant.scopes.iter().cloned().collect::<Vec<_>>().join(" "),
            });
            ([(header::CACHE_CONTROL, "no-store")], Json(answer)).into_response()
        }
        Err(text) => fail("invalid_grant", text),
    }
}

pub async fn revoke(State(app): State<Arc<App>>, body: String) -> StatusCode {
    if let Some(token) = Fields::parse(&body).one("token") {
        app.grants.lock().unwrap().revoke(token);
    }
    StatusCode::OK
}

pub async fn agents(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let Some(user) = user(&app, &headers) else {
        return refuse("Sign in first.");
    };
    let html = pages::agents(&app.grants.lock().unwrap().of_user(&user));
    page(StatusCode::OK, html, "")
}

pub async fn change_agent(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    // Other sites can post forms here, but browsers then say where from.
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|origin| origin.to_str().ok());
    let (Some(user), Some(true)) = (
        user(&app, &headers),
        origin.map(|origin| origin == app.base),
    ) else {
        return refuse("Open this page from the app.");
    };
    let fields = Fields::parse(&body);
    let id = fields.one("id").and_then(|id| id.parse().ok()).unwrap_or(0);
    let mut grants = app.grants.lock().unwrap();
    match fields.one("remove") {
        Some(scope) => grants.remove_scope(&user, id, scope),
        None => grants.disconnect(&user, id),
    }
    (StatusCode::SEE_OTHER, [(header::LOCATION, "/agents")]).into_response()
}
