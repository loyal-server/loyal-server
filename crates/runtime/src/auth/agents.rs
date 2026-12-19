//! The OAuth server with which users connect their agents, and the consent
//! screen. What a user allows is a grant; tokens only point at it.

pub(crate) mod clients;
mod connected;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_data::audit::{Actor, NewEntry};
use app_data::{Code, Exchanged, NewCode, NewGrant, NewPair, Users};
use aws_lc_rs::digest;
use axum::body::Body;
use axum::http::header::{self, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde_json::json;
use url::Url;

use clients::Client;
pub use clients::{Clients, host};
pub use connected::reading;

use super::pages::{Form, alert, escape};
use super::tokens::{TIMES, USUAL};
use super::{Change, DAY, SIGN_IN, blocking, go_to, hash, new_id, now, secret};
use crate::address::Address;
use crate::app::{Access, App, Scope};
use crate::http::{Server, json_response, not_found, wrong_method};
use crate::log::log_warn;
use crate::request;

pub const AUTHORIZE: &str = "/oauth/authorize";
pub const TOKEN: &str = "/oauth/token";
pub const REVOKE: &str = "/oauth/revoke";
pub const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource/mcp";
pub const SERVER_METADATA: &str = "/.well-known/oauth-authorization-server";
pub const MCP: &str = "/mcp";

/// How long a consent screen works.
const WAITING_TIME: Duration = Duration::from_secs(10 * 60);
const MOST_WAITING: usize = 10_000;
/// Seconds in which an agent must exchange its code.
const CODE_TIME: i64 = 60;
/// Of an agent's name, as it is shown.
const LONGEST_NAME: usize = 100;

/// Whether the server answers this path for agents.
pub fn is_agent_path(path: &str) -> bool {
    path.starts_with("/oauth/") || [RESOURCE_METADATA, SERVER_METADATA].contains(&path)
}

/// A consent screen that somebody is looking at.
struct Waiting {
    user: String,
    client: Client,
    redirect: String,
    state: Option<String>,
    challenge: String,
    /// What the screen offers. Nothing else can be granted through it.
    offered: Vec<String>,
    made: Instant,
}

/// Consent screens, by their key.
#[derive(Default)]
pub struct Consents(Mutex<HashMap<String, Waiting>>);

impl Consents {
    fn add(&self, key: String, waiting: Waiting) {
        let mut all = self.0.lock().unwrap();
        all.retain(|_, waiting| waiting.made.elapsed() < WAITING_TIME);
        if all.len() >= MOST_WAITING
            && let Some(oldest) = all.iter().min_by_key(|(_, waiting)| waiting.made)
        {
            let oldest = oldest.0.clone();
            all.remove(&oldest);
        }
        all.insert(key, waiting);
    }

    /// Only for the user who was shown it.
    fn take(&self, key: &str, user: &str) -> Option<Waiting> {
        let mut all = self.0.lock().unwrap();
        let is_own = all
            .get(key)
            .is_some_and(|waiting| waiting.user == user && waiting.made.elapsed() < WAITING_TIME);
        is_own.then(|| all.remove(key)).flatten()
    }
}

/// The scopes of the endpoints that agents can call, for a user with this role,
/// or for anyone.
pub(crate) fn agent_scopes<'a>(app: &'a App, role: Option<&str>) -> Vec<(&'a String, &'a Scope)> {
    let scopes = app.scopes.iter().filter(|(name, _)| {
        app.endpoints.iter().any(|endpoint| {
            endpoint.mcp.is_some()
                && endpoint.scope.as_ref() == Some(*name)
                && role.is_none_or(|role| super::admits(&endpoint.access, &app.roles, role))
        })
    });
    scopes.collect()
}

/// Nothing if it is there twice, since two readers could pick differently.
fn one<'a>(form: &'a Form, name: &str) -> Option<&'a str> {
    let mut found = form.all(name);
    found.next().filter(|_| found.next().is_none())
}

/// As PKCE's S256 says.
pub fn challenge(verifier: &str) -> String {
    let hash = digest::digest(&digest::SHA256, verifier.as_bytes());
    BASE64_URL_SAFE_NO_PAD.encode(hash.as_ref())
}

pub(crate) fn is_verifier(text: &str) -> bool {
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    (43..=128).contains(&text.len()) && text.bytes().all(is_allowed)
}

/// For the token endpoint, as OAuth says.
fn oauth_error(status: StatusCode, code: &str, text: &str) -> Response<Body> {
    let body = json!({ "error": code, "error_description": text }).to_string();
    json_response(status, body)
}

/// Programs in browsers may read what describes the server.
fn public_json(value: serde_json::Value) -> Response<Body> {
    let mut response = json_response(StatusCode::OK, value.to_string());
    let anyone = HeaderValue::from_static("*");
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, anyone);
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("max-age=300"),
    );
    response
}

/// Sends the browser back to the agent. Only for addresses that its document
/// lists.
pub(crate) fn send_back(
    base: &str,
    redirect: &str,
    state: Option<&str>,
    result: (&str, &str),
) -> Response<Body> {
    let Ok(mut url) = Url::parse(redirect) else {
        return not_found();
    };
    url.query_pairs_mut()
        .append_pair(result.0, result.1)
        .append_pair("iss", base);
    if let Some(state) = state {
        url.query_pairs_mut().append_pair("state", state);
    }
    go_to(url.as_str())
}

impl Server {
    /// Where agents find the OAuth server. Without a public address, only
    /// `localhost` works.
    pub(crate) fn base(&self, request: &Parts) -> String {
        match &*self.address {
            Address::Public(url) => url.origin().ascii_serialization(),
            Address::Local => format!("http://localhost:{}", self.address.port(&request.headers)),
        }
    }

    pub(crate) fn has_agents(&self) -> bool {
        self.auth().users.is_some() && !agent_scopes(self.app(), None).is_empty()
    }

    /// Everything for agents, other than `/mcp`.
    pub(crate) async fn agent_page(&self, request: &Parts, body: Body) -> Response<Body> {
        let Some(users) = self.auth().users.clone().filter(|_| self.has_agents()) else {
            return not_found();
        };
        let path = request.uri.path();
        let is_get = matches!(request.method, Method::GET | Method::HEAD);
        let answer = match path {
            RESOURCE_METADATA | SERVER_METADATA if !is_get => Err(wrong_method("GET, HEAD")),
            RESOURCE_METADATA => Ok(self.resource_metadata(request)),
            SERVER_METADATA => Ok(self.server_metadata(request)),
            AUTHORIZE if is_get => self.authorize(&users, request).await,
            AUTHORIZE if request.method == Method::POST => {
                self.consent(&users, request, body).await
            }
            AUTHORIZE => Err(wrong_method("GET, HEAD, POST")),
            TOKEN | REVOKE if request.method != Method::POST => Err(wrong_method("POST")),
            TOKEN => self.token(&users, request, body).await,
            REVOKE => self.revoke(&users, request, body).await,
            _ => Err(not_found()),
        };
        let mut response = answer.unwrap_or_else(|refusal| refusal);
        let headers = response.headers_mut();
        if !headers.contains_key(header::CACHE_CONTROL) {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        response
    }

    /// For tests, where nobody proves who they are: an access token of an agent
    /// with these scopes. Makes the user too.
    pub fn agent_as(&self, user: &app_data::User, scopes: &[String]) -> crate::Result<String> {
        let users = match self.auth().users.as_ref() {
            Some(users) if self.has_agents() => users,
            _ => return Err("no endpoint is for agents. Use \"mcp: { expose: true }\"".into()),
        };
        if let Some(name) = scopes
            .iter()
            .find(|name| !self.app().scopes.contains_key(*name))
        {
            return Err(format!("the app has no scope \"{name}\""));
        }
        let now = now();
        users.put(user, now)?;
        let (code, access, id) = (secret(), secret(), new_id());
        // Each its own agent, so that one test's grant never changes another's.
        let client = format!("https://agent.test/{id}");
        let grant = NewGrant {
            id: &id,
            client: &client,
            name: "Test agent",
            scopes,
            ends: now + DAY,
        };
        let new_code = NewCode {
            hash: hash(&code),
            challenge: String::new(),
            redirect: String::new(),
            ends: now + CODE_TIME,
        };
        if users.connect(&user.id, &grant, &new_code, now)?.is_none() {
            return Err("the user is disabled".into());
        }
        let pair = NewPair {
            access: hash(&access),
            refresh: hash(&secret()),
        };
        match users.use_code(&hash(&code), grant.client, |_| true, &pair, now)? {
            Exchanged::Pair(_) => Ok(access),
            _ => Err("the agent's token could not be made".into()),
        }
    }

    fn resource_metadata(&self, request: &Parts) -> Response<Body> {
        let base = self.base(request);
        let scopes = agent_scopes(self.app(), None);
        public_json(json!({
            "resource": format!("{base}{MCP}"),
            "resource_name": self.app().name,
            "authorization_servers": [base],
            "scopes_supported": scopes.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            "bearer_methods_supported": ["header"],
        }))
    }

    fn server_metadata(&self, request: &Parts) -> Response<Body> {
        let base = self.base(request);
        let scopes = agent_scopes(self.app(), None);
        public_json(json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}{AUTHORIZE}"),
            "token_endpoint": format!("{base}{TOKEN}"),
            "revocation_endpoint": format!("{base}{REVOKE}"),
            "scopes_supported": scopes.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "revocation_endpoint_auth_methods_supported": ["none"],
            "client_id_metadata_document_supported": true,
            "authorization_response_iss_parameter_supported": true,
        }))
    }

    /// A problem that is shown here, since the agent's address is not known to be
    /// right. Sending the browser on would make this an open redirect.
    fn agent_problem(&self, status: StatusCode, text: &str) -> Response<Body> {
        let body = format!("<p>{}</p>", escape(text));
        self.page(status, "This agent cannot connect", &body)
    }

    async fn authorize(&self, users: &Arc<Users>, request: &Parts) -> super::Answer {
        let query = request.uri.query().unwrap_or_default();
        // Signing in first means that strangers cannot make the server fetch
        // addresses.
        let Some(user) = self.user(&request.method, &request.headers)? else {
            let next = format!("{AUTHORIZE}?{query}");
            let next: String = url::form_urlencoded::byte_serialize(next.as_bytes()).collect();
            return Ok(go_to(&format!("{SIGN_IN}?next={next}")));
        };
        let form = Form::parse(query.as_bytes());
        let bad = StatusCode::BAD_REQUEST;
        let (Some(id), Some(redirect)) = (one(&form, "client_id"), one(&form, "redirect_uri"))
        else {
            return Err(self.agent_problem(bad, "The agent did not say who it is."));
        };
        let local = *self.address == Address::Local;
        let client = match self.auth().clients.find(id, local).await {
            Ok(client) => client,
            Err(problem) => {
                let text = format!("It is not known who made it: {problem}.");
                return Err(self.agent_problem(bad, &text));
            }
        };
        if !client.allows(redirect) {
            let text = "It asked to send you to an address that it has not published.";
            return Err(self.agent_problem(bad, text));
        }

        let base = self.base(request);
        let state = one(&form, "state");
        let fail = |code| Err(send_back(&base, redirect, state, ("error", code)));
        if one(&form, "response_type") != Some("code") {
            return fail("unsupported_response_type");
        }
        let challenge = one(&form, "code_challenge")
            .filter(|text| text.len() == 43 && BASE64_URL_SAFE_NO_PAD.decode(text).is_ok());
        let (Some(challenge), Some("S256")) = (challenge, one(&form, "code_challenge_method"))
        else {
            return fail("invalid_request");
        };
        if one(&form, "resource") != Some(&format!("{base}{MCP}")) {
            return fail("invalid_target");
        }
        let possible = agent_scopes(self.app(), Some(&user.role));
        let asked: Option<BTreeSet<&str>> =
            one(&form, "scope").map(|text| text.split(' ').collect());
        let (user_id, client_id, now) = (user.id.clone(), client.client_id.clone(), now());
        let find = move |users: &Users| users.find_grant(&user_id, &client_id, now);
        let current = blocking(users, find)
            .await?
            .map(|grant| grant.scopes)
            .unwrap_or_default();
        let offered: Vec<String> = (possible.iter())
            .map(|(name, _)| name.to_string())
            .filter(|name| {
                current.contains(name)
                    || asked
                        .as_ref()
                        .is_none_or(|asked| asked.contains(name.as_str()))
            })
            .collect();
        if offered.is_empty() {
            return fail("invalid_scope");
        }

        let waiting = Waiting {
            user: user.id,
            client,
            redirect: redirect.into(),
            state: state.map(String::from),
            challenge: challenge.into(),
            offered,
            made: Instant::now(),
        };
        let key = secret();
        let page = self.consent_page(StatusCode::OK, &key, &waiting, &current, None);
        self.auth().consents.add(key, waiting);
        Ok(page)
    }

    fn consent_form(
        &self,
        key: &str,
        waiting: &Waiting,
        current: &[String],
        problem: Option<&str>,
    ) -> String {
        let app = self.app();
        let is_first = current.is_empty();
        let is_ticked = |name: &str| match is_first {
            true => app
                .scopes
                .get(name)
                .is_some_and(|scope| scope.access == Access::Read),
            false => current.iter().any(|one| one == name),
        };
        let choice = |name: &str| {
            let scope = &app.scopes[name];
            let checked = if is_ticked(name) { " checked" } else { "" };
            let warning = match scope.access {
                Access::Write => {
                    "<br><small>It could do this without asking you each time.</small>"
                }
                Access::Read => "",
            };
            format!(
                "<label class=\"choice\"><input type=\"checkbox\" name=\"scope\" value=\"{}\"{checked}> <span>{}{warning}</span></label>\n",
                escape(name),
                escape(&scope.description),
            )
        };
        let (ticked, unticked): (Vec<&String>, Vec<&String>) =
            waiting.offered.iter().partition(|name| is_ticked(name));
        let group = |legend: &str, names: &[&String]| match names.is_empty() {
            true => String::new(),
            false => {
                let choices: String = names.iter().map(|name| choice(name)).collect();
                format!("<fieldset>\n<legend>{legend}</legend>\n{choices}</fieldset>\n")
            }
        };
        let has = if is_first {
            "It will be able to:"
        } else {
            "It can already:"
        };
        let times: String = TIMES
            .iter()
            .map(|(days, text)| {
                let selected = if *days == USUAL { " selected" } else { "" };
                format!("<option value=\"{days}\"{selected}>{text}</option>")
            })
            .collect();
        let from = escape(&host(&waiting.client.client_id));
        let unverified = match waiting.client.is_unverified(&waiting.redirect) {
            true => format!(
                "<p class=\"problem\" role=\"note\">We can't verify who made this agent. It runs on your computer and says it is from {from}. Connect it only if you started it yourself.</p>\n"
            ),
            false => String::new(),
        };
        format!(
            "{}<p>From: <strong>{from}</strong></p>
{unverified}<form method=\"post\" action=\"{AUTHORIZE}\">
<input type=\"hidden\" name=\"key\" value=\"{key}\">
{}{}<label for=\"days\">Access ends after</label>
<select id=\"days\" name=\"days\">{times}</select>
<p>You can change or end this at any time in Connected agents.</p>
<button name=\"choice\" value=\"cancel\">Cancel</button>
<button name=\"choice\" value=\"connect\">Connect</button>
</form>",
            alert(problem),
            group(has, &ticked),
            group("It is also asking to:", &unticked),
        )
    }

    /// Browsers apply `form-action` to where the form's answer leads, so the
    /// agent's address has to be in it.
    fn consent_page(
        &self,
        status: StatusCode,
        key: &str,
        waiting: &Waiting,
        current: &[String],
        problem: Option<&str>,
    ) -> Response<Body> {
        let name: String = waiting
            .client
            .client_name
            .chars()
            .take(LONGEST_NAME)
            .collect();
        let origin = Url::parse(&waiting.redirect)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default();
        let title = escape(&format!(
            "Connect \u{201c}{name}\u{201d} to {}?",
            self.app().name
        ));
        let html = self.consent_form(key, waiting, current, problem);
        let mut response = self.page(status, &title, &html);
        let policy = self.headers.get(header::CONTENT_SECURITY_POLICY);
        let policy = policy
            .and_then(|policy| policy.to_str().ok())
            .unwrap_or_default();
        let policy = policy.replace(
            "form-action 'self'",
            &format!("form-action 'self' {origin}"),
        );
        if let Ok(policy) = HeaderValue::from_str(&policy) {
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_SECURITY_POLICY, policy);
        }
        response
    }

    async fn consent(&self, users: &Arc<Users>, request: &Parts, body: Body) -> super::Answer {
        let user = self.user(&request.method, &request.headers)?;
        let form = self.form(request, body).await?;
        let key = form.get("key");
        let consents = &self.auth().consents;
        let waiting = user.as_ref().and_then(|user| consents.take(key, &user.id));
        let (Some(user), Some(waiting)) = (user, waiting) else {
            let text = "This page has expired. Start again from your agent.";
            return Err(self.agent_problem(StatusCode::BAD_REQUEST, text));
        };
        let base = self.base(request);
        let state = waiting.state.as_deref();
        if form.get("choice") != "connect" {
            return Ok(send_back(
                &base,
                &waiting.redirect,
                state,
                ("error", "access_denied"),
            ));
        }
        let scopes: Vec<String> = (waiting.offered.iter())
            .filter(|name| form.all("scope").any(|chosen| chosen == name.as_str()))
            .cloned()
            .collect();
        let days = form.get("days").parse::<i64>().ok();
        let days = days.filter(|days| TIMES.iter().any(|(time, _)| time == days));
        let problem = match (scopes.is_empty(), days) {
            (true, _) => Some("Choose what the agent can do"),
            (false, None) => Some("Choose when access ends"),
            _ => None,
        };
        let client_id = waiting.client.client_id.clone();
        if let Some(problem) = problem {
            let (id, client) = (user.id.clone(), client_id.clone());
            let find = move |users: &Users| users.find_grant(&id, &client, now());
            let current = blocking(users, find).await?.map(|grant| grant.scopes);
            let current = current.unwrap_or_default();
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            let page = self.consent_page(status, key, &waiting, &current, Some(problem));
            consents.add(key.into(), waiting);
            return Ok(page);
        }

        let now = now();
        let (id, client) = (user.id.clone(), client_id.clone());
        let find = move |users: &Users| users.find_grant(&id, &client, now);
        let before = blocking(users, find).await?;
        let code = secret();
        let new_code = NewCode {
            hash: hash(&code),
            challenge: waiting.challenge.clone(),
            redirect: waiting.redirect.clone(),
            ends: now + CODE_TIME,
        };
        let name: String = waiting
            .client
            .client_name
            .chars()
            .take(LONGEST_NAME)
            .collect();
        let ends = now + days.unwrap_or(USUAL) * DAY;
        let detail = format!("{} {}", host(&client_id), scopes.join(" "));
        let change = Change {
            user: user.id.clone(),
            action: match before {
                Some(_) => "agent.change",
                None => "agent.connect",
            },
            detail: Some(detail),
        };
        let user_id = user.id.clone();
        let connect = move |users: &Users| {
            let grant = NewGrant {
                id: &new_id(),
                client: &client_id,
                name: &name,
                scopes: &scopes,
                ends,
            };
            users.connect(&user_id, &grant, &new_code, now)
        };
        if self
            .audited(users, change, connect, Option::is_some)
            .await?
            .is_none()
        {
            return Ok(go_to(SIGN_IN));
        }
        Ok(send_back(&base, &waiting.redirect, state, ("code", &code)))
    }

    async fn token(&self, users: &Arc<Users>, request: &Parts, body: Body) -> super::Answer {
        let form = self.form(request, body).await?;
        let bad = StatusCode::BAD_REQUEST;
        let resource = format!("{}{MCP}", self.base(request));
        if form.all("resource").next().is_some() && one(&form, "resource") != Some(&resource) {
            return Err(oauth_error(
                bad,
                "invalid_target",
                "Tokens are only for this app's /mcp",
            ));
        }
        let get = |name| one(&form, name).unwrap_or_default().to_string();
        let client = get("client_id");
        let (access, refresh) = (secret(), secret());
        let pair = NewPair {
            access: hash(&access),
            refresh: hash(&refresh),
        };
        let now = now();
        let exchanged = match get("grant_type").as_str() {
            "authorization_code" => {
                let (code, redirect, verifier) =
                    (get("code"), get("redirect_uri"), get("code_verifier"));
                let check = move |code: &Code| {
                    code.redirect == redirect
                        && is_verifier(&verifier)
                        && challenge(&verifier) == code.challenge
                };
                let exchange =
                    move |users: &Users| users.use_code(&hash(&code), &client, check, &pair, now);
                blocking(users, exchange).await?
            }
            "refresh_token" => {
                let token = get("refresh_token");
                let exchange =
                    move |users: &Users| users.refresh(&hash(&token), &client, &pair, now);
                blocking(users, exchange).await?
            }
            _ => {
                let text = "Use authorization_code or refresh_token";
                return Err(oauth_error(bad, "unsupported_grant_type", text));
            }
        };
        let issued = match exchanged {
            Exchanged::Pair(issued) => issued,
            Exchanged::Refused => {
                let text = "The code or token is not valid, or not any more";
                return Err(oauth_error(bad, "invalid_grant", text));
            }
            Exchanged::Reused { grant } => {
                log_warn!(
                    "a code or refresh token of grant {grant} was used a second time, so all tokens of the grant have ended. Somebody else may have had it"
                );
                let text = "The code or token was used before. Connect again";
                return Err(oauth_error(bad, "invalid_grant", text));
            }
        };
        let body = json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": issued.access_ends - now,
            "refresh_token": refresh,
            // Can be less than the agent asked for.
            "scope": issued.scopes.join(" "),
        });
        Ok(json_response(StatusCode::OK, body.to_string()))
    }

    /// Always says yes, as OAuth asks, so that nobody learns which tokens exist.
    async fn revoke(&self, users: &Arc<Users>, request: &Parts, body: Body) -> super::Answer {
        let form = self.form(request, body).await?;
        let token = form.get("token").to_string();
        let client = form.get("client_id").to_string();
        let audit = self.auth().audit.clone();
        let number = request::id().map(|id| id.number() as i64);
        let revoke = move |users: &Users| {
            let Some(revoked) = users.revoke_agent_token(&hash(&token), &client)? else {
                return Ok(());
            };
            if let (true, Some(audit)) = (revoked.is_grant, audit) {
                let entry = NewEntry {
                    actor: Actor::User(revoked.user.clone()),
                    action: "agent.disconnect",
                    subject: Some(revoked.user),
                    detail: Some(host(&client)),
                    request: number,
                };
                let at = request::milliseconds(std::time::SystemTime::now()) as i64;
                audit.end(audit.begin(&entry, at)?, true)?;
            }
            Ok(())
        };
        blocking(users, revoke).await?;
        Ok(json_response(StatusCode::OK, "{}".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_as_pkce_says() {
        // From RFC 7636, appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert!(is_verifier(verifier));
        assert_eq!(
            challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(is_verifier(&"a".repeat(43)) && !is_verifier(&"a".repeat(42)));
        assert!(!is_verifier(&"a".repeat(129)) && !is_verifier(&format!("{}+", "a".repeat(43))));
    }

    #[test]
    fn only_our_paths_are_for_agents() {
        assert!(is_agent_path(AUTHORIZE) && is_agent_path(TOKEN) && is_agent_path(SERVER_METADATA));
        assert!(!is_agent_path("/.well-known/other") && !is_agent_path("/oauth"));
    }

    #[test]
    fn errors_go_back_with_the_issuer_and_state() {
        let response = send_back(
            "https://a.example",
            "https://agent.example/back?x=1",
            Some("s t"),
            ("error", "access_denied"),
        );
        let location = response.headers()[header::LOCATION].to_str().unwrap();
        assert_eq!(
            location,
            "https://agent.example/back?x=1&error=access_denied&iss=https%3A%2F%2Fa.example&state=s+t"
        );
    }
}
