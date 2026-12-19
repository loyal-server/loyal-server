//! Who is signed in, and the server's own pages below `/auth/`.

mod account;
pub(crate) mod agents;
pub(crate) mod pages;
mod passkeys;
mod password;
mod providers;
mod tokens;
mod tries;
pub(crate) mod webauthn;
mod with;

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use std::collections::HashMap;

use app_data::{
    Entering, Entry, Folder, Hash, LONGEST_SESSION, NewSession, User, Users, Wanted,
    normalize_email,
};
use aws_lc_rs::{digest, rand};
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use tokio::sync::Semaphore;
use url::{Position, Url};

use crate::address::{Address, names_its_page};
use crate::app::{App, Audience, SignUp};
use crate::fetch::{Fetcher, Outside};
use crate::http::{
    Server, busy, error, json_response, not_found, read, wrong_method, wrong_origin,
};
use crate::log::{log_error, log_warn};
use crate::mail::{Letter, Mail};
use crate::request::{self, Way as Using};
use crate::room::Room;
use crate::{Result, is_email, needs_data};
use app_data::admins::{Admins, AgentsOff};
use app_data::audit::{Actor, Audit, NewEntry};

pub use pages::escape;
use pages::{Form, browser, choose_password_form, what_happens};
pub use passkeys::{PASSKEYS_OFF, passkeys_work};
use password::Passwords;
pub use providers::Need;
use providers::Providers;
pub(crate) use tokens::bearer;
use tokens::ends;
use tries::{TooMany, Tries};
use with::WITH;

/// Followed by the secret.
pub const LINK: &str = "/auth/link/";
pub const SIGN_IN: &str = "/auth/sign-in";
/// Where people say which address gets a link.
const EMAIL: &str = "/auth/email";
const ACCOUNT: &str = "/auth/account";
const NEW_TOKEN: &str = "/auth/account/token";
const SIGN_OUT: &str = "/auth/sign-out";
const USER: &str = "/auth/user";
/// The user's Connected agents.
pub const AGENTS: &str = "/auth/agents";
/// Where everything for passkeys begins.
const PASSKEY: &str = "/auth/passkey";

const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;
/// For those that people ask for themselves.
pub const LINK_TIME: i64 = HOUR;
const FORM_KB: usize = 8;
/// Letters that can be on their way at the same time.
const MOST_LETTERS: usize = 1000;

/// `None` if we cannot know.
type Client = Option<IpAddr>;

pub fn now() -> i64 {
    app_data::now() / 1000
}

/// Nobody can guess it.
pub fn secret() -> String {
    let mut bytes = [0; 32];
    rand::fill(&mut bytes).expect("the system has random numbers");
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

/// Fast is fine here, since nobody can try all secrets.
/// Names somebody in the audit trail who may have no account yet, without their
/// address.
pub fn email_subject(email: &str) -> String {
    let hash = digest::digest(&digest::SHA256, app_data::normalize_email(email).as_bytes());
    let hex: String = hash.as_ref()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("email {hex}")
}

pub fn hash(secret: &str) -> Hash {
    let hash = digest::digest(&digest::SHA256, secret.as_bytes());
    hash.as_ref().try_into().expect("has 32 bytes")
}

pub struct Auth {
    /// `None` if the app declares no roles, and so has no users.
    users: Option<Arc<Users>>,
    /// Where changes of users to their own accounts are written first.
    audit: Option<Arc<Audit>>,
    roles: Vec<String>,
    sign_up: SignUp,
    /// Whether users can sign in with a password.
    password: bool,
    /// Whether users can make API tokens.
    tokens: bool,
    providers: Providers,
    passkeys: bool,
    challenges: passkeys::Challenges,
    /// CSS of the app, for our pages.
    style: String,
    mail: Mail,
    letters: Arc<Semaphore>,
    passwords: Passwords,
    tries: Tries,
    /// When the log last said that somebody guesses passwords.
    warned: Mutex<Option<Instant>>,
    /// The documents of agents that users connect.
    clients: agents::Clients,
    consents: agents::Consents,
    /// Only to read what agents did.
    data: Option<Folder>,
    /// What operators turned off for agents. With the users.
    admins: Option<Arc<Admins>>,
}

impl Auth {
    /// `None` if the app has no users.
    pub(crate) fn users(&self) -> Option<&Arc<Users>> {
        self.users.as_ref()
    }

    /// What operators turned off for agents. If that cannot be read, everything.
    pub(crate) fn agents_off(&self) -> AgentsOff {
        let Some(admins) = &self.admins else {
            return AgentsOff::default();
        };
        admins.agents_off().unwrap_or_else(|problem| {
            log_warn!("what is off for agents cannot be read, so all of it is: {problem}");
            AgentsOff {
                app: true,
                ..AgentsOff::default()
            }
        })
    }

    /// `style` is what the app has in its `auth.css`. Credentials of providers come
    /// from the environment, or else from `more`.
    pub fn start(
        app: &App,
        style: &str,
        data: Option<&Folder>,
        mail: Mail,
        more: &HashMap<String, String>,
        need: Need,
        fetcher: Arc<Fetcher>,
    ) -> Result<Self> {
        let (users, audit, admins) = match (&app.roles[..], data) {
            ([], _) => (None, None, None),
            (_, None) => return Err(needs_data()),
            (_, Some(data)) => (
                Some(data.users()?.into()),
                Some(data.audit()?.into()),
                Some(data.admins()?.into()),
            ),
        };
        Ok(Self {
            users,
            audit,
            roles: app.roles.clone(),
            sign_up: app
                .sign_in
                .as_ref()
                .map_or(SignUp::Invited, |rules| rules.sign_up),
            password: app.sign_in.as_ref().is_some_and(|rules| rules.password),
            tokens: app.sign_in.as_ref().is_some_and(|rules| rules.tokens),
            providers: Providers::start(app, more, need, Outside::network())?,
            passkeys: app.sign_in.as_ref().is_some_and(|rules| rules.passkeys),
            challenges: passkeys::Challenges::default(),
            // This means the same in CSS, and cannot end the part of the page.
            style: style.replace("</", "<\\/"),
            mail,
            letters: Arc::new(Semaphore::new(MOST_LETTERS)),
            passwords: Passwords::new(),
            tries: Tries::new(),
            warned: Mutex::default(),
            clients: agents::Clients::new(fetcher),
            consents: agents::Consents::default(),
            data: data.map(agents::reading),
            admins,
        })
    }
}

/// Browsers accept the first name only for this exact host and with HTTPS. Without
/// that, all ports of a computer share their cookies, so it names the app.
fn cookie_name(address: &Address, app: &str) -> String {
    match address.is_https() {
        true => "__Host-session".into(),
        false => format!("session-{app}"),
    }
}

/// With an age of 0, the browser forgets it.
fn cookie(address: &Address, app: &str, secret: &str, age: i64) -> HeaderValue {
    let name = cookie_name(address, app);
    let secure = if address.is_https() { "; Secure" } else { "" };
    let text = format!("{name}={secret}; Path=/; Max-Age={age}; HttpOnly; SameSite=Lax{secure}");
    HeaderValue::from_str(&text).expect("the app's name was checked")
}

pub(crate) fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let all = headers.get_all(header::COOKIE).iter();
    let mut cookies = all
        .filter_map(|all| all.to_str().ok())
        .flat_map(|all| all.split(';'));
    cookies.find_map(|one| {
        let (given, value) = one.trim().split_once('=')?;
        (given == name).then_some(value)
    })
}

fn session(headers: &HeaderMap, name: &str) -> Option<Hash> {
    cookie_value(headers, name).map(hash)
}

/// What acts for a user. It can do at most what the user can.
#[derive(Debug, Clone, PartialEq)]
pub enum Via {
    Browser,
    /// With these scopes.
    Token(Vec<String>),
    /// An agent, with the scopes of this grant.
    Agent {
        grant: String,
        scopes: Vec<String>,
    },
}

/// Who makes a call. Never only a user, so that nothing forgets to look at the rest.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub user: User,
    pub via: Via,
}

/// Why somebody may not call an endpoint.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    SignIn,
    Role,
    /// The endpoint is not for tokens.
    Token,
    /// The token lacks this one.
    Scope(String),
}

impl Refusal {
    pub fn response(self) -> Response<Body> {
        if let Self::Scope(scope) = self {
            let message = format!("The token lacks the scope {scope}");
            let response = error(StatusCode::FORBIDDEN, "missing_scope", &message);
            let reason = format!("Bearer error=\"insufficient_scope\", scope=\"{scope}\"");
            return challenge(response, &reason);
        }
        let (status, code, message) = match self {
            Self::SignIn => (
                StatusCode::UNAUTHORIZED,
                "sign_in_required",
                "Sign in first",
            ),
            Self::Role => (
                StatusCode::FORBIDDEN,
                "not_allowed",
                "Your account cannot do this",
            ),
            Self::Token | Self::Scope(_) => (
                StatusCode::FORBIDDEN,
                "not_allowed",
                "API tokens cannot call this",
            ),
        };
        error(status, code, message)
    }
}

/// Says what programs have to send instead.
fn challenge(mut response: Response<Body>, reason: &str) -> Response<Body> {
    let reason = HeaderValue::from_str(reason).expect("names of scopes are checked");
    let headers = response.headers_mut();
    headers.insert(header::WWW_AUTHENTICATE, reason);
    response
}

/// Whether users with this role may call an endpoint.
pub(crate) fn admits(audience: &Audience, roles: &[String], role: &str) -> bool {
    let is_listed = |list: &[String]| list.iter().any(|one| one == role);
    is_listed(roles)
        && match audience {
            Audience::Public | Audience::User => true,
            Audience::Roles(allowed) => is_listed(allowed),
        }
}

/// Returns the caller as the handler may see them. A role that this version of the
/// app does not have gives no rights at all.
pub fn admit(
    audience: &Audience,
    scope: Option<&str>,
    roles: &[String],
    caller: Option<Identity>,
) -> std::result::Result<Option<Identity>, Refusal> {
    let scopes = caller.as_ref().and_then(|caller| match &caller.via {
        Via::Browser => None,
        Via::Token(scopes) | Via::Agent { scopes, .. } => Some(scopes),
    });
    if let Some(scopes) = scopes {
        let scope = scope.ok_or(Refusal::Token)?;
        if !scopes.iter().any(|one| one == scope) {
            return Err(Refusal::Scope(scope.into()));
        }
    }
    let is_admitted = |caller: &Identity| admits(audience, roles, &caller.user.role);
    if *audience == Audience::Public {
        return Ok(caller.filter(is_admitted));
    }
    let caller = caller.ok_or(Refusal::SignIn)?;
    match is_admitted(&caller) {
        true => Ok(Some(caller)),
        false => Err(Refusal::Role),
    }
}

type Answer = std::result::Result<Response<Body>, Response<Body>>;

fn failed(problem: &str) -> Response<Body> {
    log_error!("users cannot be read or changed: {problem}");
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    error(status, "internal", "Internal error")
}

/// Writes wait for the disk.
pub(crate) async fn blocking<T: Send + 'static>(
    users: &Arc<Users>,
    work: impl FnOnce(&Users) -> Result<T> + Send + 'static,
) -> std::result::Result<T, Response<Body>> {
    let users = users.clone();
    let done = tokio::task::spawn_blocking(move || work(&users)).await;
    let done = done.unwrap_or_else(|_| Err("the task failed".into()));
    done.map_err(|problem| failed(&problem))
}

/// What a user changes about their own account.
pub(crate) struct Change {
    /// The user's ID.
    pub user: String,
    /// Such as "password.change".
    pub action: &'static str,
    /// Never secrets or email addresses.
    pub detail: Option<String>,
}

impl Server {
    /// Like `blocking`, after an entry in the audit trail. `changed` says whether
    /// the result means that something changed.
    pub(crate) async fn audited<T: Send + 'static>(
        &self,
        users: &Arc<Users>,
        change: Change,
        work: impl FnOnce(&Users) -> Result<T> + Send + 'static,
        changed: fn(&T) -> bool,
    ) -> std::result::Result<T, Response<Body>> {
        let audit = self.auth().audit.clone();
        let entry = NewEntry {
            actor: Actor::User(change.user.clone()),
            action: change.action,
            subject: Some(change.user),
            detail: change.detail,
            request: request::id().map(|id| id.number() as i64),
        };
        blocking(users, move |users| {
            let Some(audit) = audit else {
                return work(users);
            };
            let at = request::milliseconds(std::time::SystemTime::now()) as i64;
            let id = audit.begin(&entry, at)?;
            let result = work(users);
            let _ = audit.end(id, result.as_ref().is_ok_and(changed));
            result
        })
        .await
    }

    pub(crate) fn auth(&self) -> &Auth {
        &self.endpoints.auth
    }

    fn cookie_name(&self) -> String {
        cookie_name(&self.address, &self.app().name)
    }

    /// Who makes a call, and by what. A request with a token ignores cookies. The
    /// error is the answer.
    pub(crate) fn caller(
        &self,
        method: &Method,
        headers: &HeaderMap,
    ) -> std::result::Result<Option<Identity>, Response<Body>> {
        if let (Some(users), Some(token)) = (&self.auth().users, bearer(headers)) {
            let caller = self.token_caller(users, token).map_err(|e| failed(&e))?;
            let invalid = || {
                let message = "The token is not valid, or not any more";
                let response = error(StatusCode::UNAUTHORIZED, "invalid_token", message);
                challenge(response, "Bearer error=\"invalid_token\"")
            };
            let caller = caller.ok_or_else(invalid)?;
            let id = caller.user.id.clone();
            request::note(|facts| (facts.user, facts.way) = (Some(id), Some(Using::Token)));
            return Ok(Some(caller));
        }
        let user = self.user(method, headers)?;
        let via = Via::Browser;
        Ok(user.map(|user| Identity { user, via }))
    }

    /// Who sent a request, as their browser says. This is all that our own pages look
    /// at, so a token can never change an account. Looked up every time, so that
    /// changes apply at once. The error is the answer.
    pub(crate) fn user(
        &self,
        method: &Method,
        headers: &HeaderMap,
    ) -> std::result::Result<Option<User>, Response<Body>> {
        let Some(users) = &self.auth().users else {
            return Ok(None);
        };
        let Some(session) = session(headers, &self.cookie_name()) else {
            return Ok(None);
        };
        let now = now();
        let found = users.find_session(&session, now).map_err(|e| failed(&e))?;
        let Some((user, is_stale)) = found else {
            return Ok(None);
        };
        // Whatever sends a cookie is a browser, and every browser says this. So
        // there is something odd about a request that does not.
        if !matches!(*method, Method::GET | Method::HEAD) && !names_its_page(headers) {
            return Err(wrong_origin());
        }
        if is_stale {
            let users = users.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(problem) = users.touch(&session, now) {
                    log_warn!("the use of a session cannot be noted: {problem}");
                }
            });
        }
        let id = user.id.clone();
        request::note(|facts| (facts.user, facts.way) = (Some(id), Some(Using::Browser)));
        Ok(Some(user))
    }

    /// For development and tests, where nobody proves who they are. Makes the user,
    /// and returns a `set-cookie` header with a new session.
    pub fn sign_in_as(&self, user: &User) -> Result<HeaderValue> {
        let users = self.auth().users.as_ref();
        let users = users.ok_or("the app has no users, because app.config.ts declares no roles")?;
        let (secret, now) = (secret(), now());
        users.put(user, now)?;
        let session = NewSession {
            hash: hash(&secret),
            browser: String::new(),
        };
        users.add_session(&session, &user.id, now)?;
        Ok(self.session_cookie(&secret))
    }

    fn session_cookie(&self, secret: &str) -> HeaderValue {
        cookie(&self.address, &self.app().name, secret, LONGEST_SESSION)
    }

    fn no_cookie(&self) -> HeaderValue {
        cookie(&self.address, &self.app().name, "", 0)
    }

    /// Everything below `/auth/`.
    pub(crate) async fn auth_page(
        &self,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Response<Body> {
        let Some(users) = &self.auth().users else {
            return not_found();
        };
        let answer = match request.uri.path() {
            USER => self.who(request),
            SIGN_OUT => self.sign_out(users, request).await,
            SIGN_IN => self.sign_in(users, request, body, client).await,
            EMAIL => self.email(users, request, body, client).await,
            ACCOUNT => self.account(users, request, body, client).await,
            NEW_TOKEN => self.token_page(users, request, body, client).await,
            AGENTS => self.agents_page(users, request, body).await,
            path if path.starts_with(PASSKEY) => self.passkey(users, request, body, client).await,
            path => match (path.strip_prefix(LINK), path.strip_prefix(WITH)) {
                (Some(secret), _) => self.link(users, request, body, secret).await,
                (_, Some(rest)) => self.with(users, request, rest, client).await,
                _ => Err(not_found()),
            },
        };
        let mut response = answer.unwrap_or_else(|refusal| refusal);
        let no_store = HeaderValue::from_static("no-store");
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, no_store);
        response
    }

    async fn form(&self, request: &Parts, body: Body) -> std::result::Result<Form, Response<Body>> {
        let kind = request.headers.get(header::CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        let kind = kind.split(';').next().unwrap_or_default().trim();
        if !kind.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
            let status = StatusCode::UNSUPPORTED_MEDIA_TYPE;
            return Err(error(status, "not_a_form", "Send a form"));
        }
        let mut room = Room::new(&self.endpoints.bodies);
        Ok(Form::parse(&read(body, FORM_KB, &mut room).await?))
    }

    /// Returns the id of the user and the hash of the password. The inner error is for
    /// the user, and is the same whether or not there is an account.
    async fn check_password(
        &self,
        users: &Users,
        email: &str,
        password: &str,
        client: Client,
    ) -> std::result::Result<
        std::result::Result<(String, String), (StatusCode, String)>,
        Response<Body>,
    > {
        let auth = self.auth();
        let counted = match auth.tries.password(client, &normalize_email(email)) {
            Ok(counted) => counted,
            Err(too_many) => {
                let problem = match too_many {
                    TooMany::Client(wait) => {
                        format!("Too many wrong passwords. Try again in {}", minutes(wait))
                    }
                    TooMany::Account => {
                        let mut warned = auth.warned.lock().expect("nothing panics with it");
                        if warned.is_none_or(|at| at.elapsed() > Duration::from_secs(60)) {
                            *warned = Some(Instant::now());
                            log_warn!(
                                "an account gets too many wrong passwords. Until that ends, its owner may need a link to sign in"
                            );
                        }
                        "Too many wrong passwords for this account. Use a link to choose a new one"
                            .into()
                    }
                };
                return Ok(Err((StatusCode::TOO_MANY_REQUESTS, problem)));
            }
        };
        let found = users.find_password(email).map_err(|e| failed(&e))?;
        let (id, stored) = found.unwrap_or_default();
        let matches = auth
            .passwords
            .matches(password.into(), stored.clone())
            .await;
        match (matches, stored) {
            (Ok(true), Some(stored)) => {
                auth.tries.give_back(counted);
                Ok(Ok((id, stored)))
            }
            (Ok(_), _) => {
                let problem = "The address or the password is wrong".into();
                Ok(Err((StatusCode::UNAUTHORIZED, problem)))
            }
            (Err(_), _) => {
                auth.tries.give_back(counted);
                Err(busy())
            }
        }
    }

    /// Of one that somebody chooses, in the fields `new` and `again`.
    fn password_problem(&self, form: &Form, email: &str) -> Option<String> {
        let new = form.get("new");
        if new != form.get("again") {
            return Some("The two passwords are not the same".into());
        }
        password::problem(new, email, &self.app().name).map(String::from)
    }

    async fn hash_password(&self, password: &str) -> std::result::Result<String, Response<Body>> {
        let hash = self.auth().passwords.hash(password.into()).await;
        hash.map_err(|_| busy())
    }

    async fn sign_in(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Answer {
        let title = "Sign in";
        match request.method {
            Method::GET | Method::HEAD => {
                let next = next_page(request.uri.query());
                Ok(self.page(StatusCode::OK, title, &self.sign_in_form(&next, "", None)))
            }
            Method::POST if !self.auth().password => Err(not_found()),
            Method::POST => {
                let form = self.form(request, body).await?;
                let (next, email) = (local_page(form.get("next")), form.get("email"));
                let checked = self.check_password(users, email, form.get("password"), client);
                let (id, password) = match checked.await? {
                    Ok(user) => user,
                    Err((status, problem)) => {
                        let form = self.sign_in_form(&next, email, Some(&problem));
                        return Err(self.page(status, title, &form));
                    }
                };
                let (secret, new) = new_session(&request.headers);
                // Somebody may have been signed in before.
                let old = session(&request.headers, &self.cookie_name());
                let sign_in = move |users: &Users| {
                    if let Some(old) = old {
                        users.end_session(&old)?;
                    }
                    users.sign_in(&new, &id, &password, now())
                };
                if !blocking(users, sign_in).await? {
                    let problem = "Your account has just changed. Try again";
                    let form = self.sign_in_form(&next, email, Some(problem));
                    return Err(self.page(StatusCode::UNAUTHORIZED, title, &form));
                }
                Ok(self.signed_in(&next, &secret))
            }
            _ => Err(wrong_method("GET, HEAD, POST")),
        }
    }

    fn signed_in(&self, next: &str, secret: &str) -> Response<Body> {
        let mut response = go_to(next);
        let cookie = self.session_cookie(secret);
        response.headers_mut().insert(header::SET_COOKIE, cookie);
        response
    }

    /// Says the same for every address, at the same speed.
    async fn email(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Answer {
        if self.auth().mail.post.is_none() {
            return Err(not_found());
        }
        let title = match (self.auth().sign_up, self.auth().password) {
            (SignUp::Open, true) => "Create an account or choose a new password",
            (SignUp::Invited, true) => "Choose a new password",
            (SignUp::Open, false) => "Create an account or sign in",
            (SignUp::Invited, false) => "Get a link to sign in",
        };
        match request.method {
            Method::GET | Method::HEAD => {
                Ok(self.page(StatusCode::OK, title, &self.email_form("", None)))
            }
            Method::POST => {
                let form = self.form(request, body).await?;
                let email = normalize_email(form.get("email"));
                let refuse = |status, problem: &str| {
                    let form = self.email_form(form.get("email"), Some(problem));
                    Err(self.page(status, title, &form))
                };
                if !is_email(&email) {
                    let problem = "This is not an email address";
                    return refuse(StatusCode::UNPROCESSABLE_ENTITY, problem);
                }
                if let Err(wait) = self.auth().tries.link(client, &email) {
                    let problem = format!("Too many links. Try again in {}", minutes(wait));
                    return refuse(StatusCode::TOO_MANY_REQUESTS, &problem);
                }
                self.send_link(users, &request.headers, &email);
                let text = format!(
                    "<p>If <strong>{}</strong> can have an account here, an email with a link is on its way. The link works once, for 1 hour.</p>
<p>If nothing arrives in a few minutes, look in your spam folder.</p>",
                    escape(&email)
                );
                Ok(self.page(StatusCode::OK, "Look at your email", &text))
            }
            _ => Err(wrong_method("GET, HEAD, POST")),
        }
    }

    /// Does everything later, since how long it takes would tell who has an account.
    fn send_link(&self, users: &Arc<Users>, headers: &HeaderMap, email: &str) {
        let auth = self.auth();
        let Some(post) = auth.mail.post.clone() else {
            return;
        };
        let Ok(permit) = auth.letters.clone().try_acquire_owned() else {
            log_warn!("too many emails wait for the mail server, so one was not sent");
            return;
        };
        let role = match auth.sign_up {
            SignUp::Open => auth.roles.first().cloned(),
            SignUp::Invited => None,
        };
        let secret = secret();
        let link = self.address.link(&secret, self.address.port(headers));
        let (users, to, app) = (users.clone(), email.to_string(), self.app().name.clone());
        let password = auth.password;
        tokio::spawn(async move {
            let _permit = permit;
            let email = to.clone();
            let ask = move |users: &Users| {
                let now = now();
                let ends = now + LINK_TIME;
                users.ask_for_link(&hash(&secret), &email, role.as_deref(), now, ends)
            };
            // What went wrong is in the log already.
            let Ok(Some(wanted)) = blocking(&users, ask).await else {
                return;
            };
            if let Err(problem) = post(letter(wanted, to, &app, &link, password)).await {
                log_error!("an email could not be sent: {problem}");
            }
        });
    }

    /// For the front end.
    fn who(&self, request: &Parts) -> Answer {
        if request.method != Method::GET {
            return Err(wrong_method("GET"));
        }
        let user = self.user(&request.method, &request.headers)?;
        // Like an endpoint for everyone.
        let roles = &self.auth().roles;
        let user = user.filter(|user| admits(&Audience::Public, roles, &user.role));
        let json = serde_json::to_string(&user).expect("is plain data");
        Ok(json_response(StatusCode::OK, json))
    }

    async fn sign_out(&self, users: &Arc<Users>, request: &Parts) -> Answer {
        if request.method != Method::POST {
            return Err(wrong_method("POST"));
        }
        // Checks where it comes from too.
        self.user(&request.method, &request.headers)?;
        if let Some(session) = session(&request.headers, &self.cookie_name()) {
            blocking(users, move |users| users.end_session(&session)).await?;
        }
        let mut response = json_response(StatusCode::OK, "null".into());
        let headers = response.headers_mut();
        headers.insert(header::SET_COOKIE, self.no_cookie());
        Ok(response)
    }

    fn gone(&self) -> Response<Body> {
        self.page(
            StatusCode::GONE,
            "This link does not work any more",
            "<p>Links work once, and only for some time. Ask for a new one.</p>",
        )
    }

    /// Opening a link changes nothing, because mail filters and previews do that
    /// too.
    async fn link(&self, users: &Arc<Users>, request: &Parts, body: Body, link: &str) -> Answer {
        let has_password = self.auth().password;
        let title = match has_password {
            true => "Choose a password",
            false => "Sign in",
        };
        let is_post = match request.method {
            Method::GET | Method::HEAD => false,
            Method::POST => true,
            _ => return Err(wrong_method("GET, HEAD, POST")),
        };
        let secret = link;
        let link = hash(link);
        let email = users.find_link(&link, now()).map_err(|e| failed(&e))?;
        let email = email.ok_or_else(|| self.gone())?;
        let user = users.find(&email).map_err(|e| failed(&e))?;
        let is_new = user.is_none();
        let question = match user {
            Some(user) => self.ends_question(users, &user.id),
            None => Ok(String::new()),
        };
        let question = question.map_err(|e| failed(&e))?;
        let form = |problem: Option<&str>| {
            let encoded: String = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
            let buttons = self.provider_buttons(&format!("link={encoded}"));
            let others = match (buttons.is_empty(), has_password) {
                (true, _) => String::new(),
                (false, true) => format!("<h2>Or without a password</h2>\n{buttons}"),
                (false, false) => format!("<h2>Or with another account</h2>\n{buttons}"),
            };
            let form = match has_password {
                true => choose_password_form(&email, is_new, &question, problem),
                false => format!(
                    "<p>For <strong>{}</strong>. {}</p>
<form method=\"post\">
{question}<button>Sign in</button>
</form>",
                    escape(&email),
                    what_happens(is_new),
                ),
            };
            form + &others
        };
        if !is_post {
            return Ok(self.page(StatusCode::OK, title, &form(None)));
        }
        let given = self.form(request, body).await?;
        let password = match has_password {
            true => {
                if let Some(problem) = self.password_problem(&given, &email) {
                    let status = StatusCode::UNPROCESSABLE_ENTITY;
                    return Err(self.page(status, title, &form(Some(&problem))));
                }
                Some(self.hash_password(given.get("new")).await?)
            }
            false => None,
        };
        let (secret, session) = new_session(&request.headers);
        let id = new_id();
        let ends = ends(&given);
        let who = self.link_user(users, link, id.clone()).await?;
        let detail = password
            .is_some()
            .then(|| "with a new password".to_string());
        let audited = Change {
            user: who,
            action: "link.use",
            detail,
        };
        let use_link = move |users: &Users| {
            let entering = Entering {
                password: password.as_deref(),
                identity: None,
                ends,
            };
            users.use_link(&link, &id, &entering, &session, now())
        };
        let is_in = |entry: &Entry| *entry == Entry::In;
        match self.audited(users, audited, use_link, is_in).await? {
            Entry::In => Ok(self.signed_in("/", &secret)),
            _ => Err(self.gone()),
        }
    }

    /// Who will use `link`: a user who has an account already, or else `id`.
    async fn link_user(
        &self,
        users: &Arc<Users>,
        link: Hash,
        id: String,
    ) -> std::result::Result<String, Response<Body>> {
        let find = move |users: &Users| {
            let email = users.find_link(&link, now())?;
            let user = match email {
                Some(email) => users.find(&email)?,
                None => None,
            };
            Ok(user.map_or(id, |user| user.id))
        };
        blocking(users, find).await
    }
}

/// And the secret for its cookie.
fn new_session(headers: &HeaderMap) -> (String, NewSession) {
    let secret = secret();
    let session = NewSession {
        hash: hash(&secret),
        browser: browser(headers),
    };
    (secret, session)
}

fn minutes(time: Duration) -> String {
    match time.as_secs().div_ceil(60).max(1) {
        1 => "1 minute".into(),
        minutes => format!("{minutes} minutes"),
    }
}

/// `password` says whether the app has passwords.
fn letter(wanted: Wanted, to: String, app: &str, link: &str, password: bool) -> Letter {
    let (subject, purpose) = match (wanted, password) {
        (Wanted::Account, true) => (
            format!("Create your account for {app}"),
            "choose a password and create your account",
        ),
        (Wanted::Password, true) => (
            format!("Choose a new password for {app}"),
            "choose a new password. You have an account already",
        ),
        (Wanted::Account, false) => (
            format!("Create your account for {app}"),
            "create your account",
        ),
        (Wanted::Password, false) => (
            format!("Sign in to {app}"),
            "sign in. You have an account already",
        ),
    };
    let text = format!(
        "Open this link to {purpose}:

{link}

It works once, for 1 hour. If you did not ask for this, ignore this email. Do not pass the link on: whoever has it can use your account.
"
    );
    Letter { to, subject, text }
}

/// With `GET`, also after a form.
pub fn go_to(path: &str) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SEE_OTHER;
    let path = HeaderValue::from_str(path).unwrap_or(HeaderValue::from_static("/"));
    response.headers_mut().insert(header::LOCATION, path);
    response
}

pub fn new_id() -> String {
    let mut bytes = [0; 16];
    rand::fill(&mut bytes).expect("the system has random numbers");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Where to go after signing in, from the `next` in a query.
pub fn next_page(query: Option<&str>) -> String {
    let pairs = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    let next = pairs.into_iter().find(|(name, _)| name == "next");
    local_page(next.as_ref().map_or("", |(_, next)| next))
}

/// Only a place in the app, since anyone can make a link to another.
pub(crate) fn local_page(next: &str) -> String {
    let base = Url::parse("http://app.invalid").expect("is an address");
    // As the parser understood it, so that browsers cannot read it in another way.
    let next = base.join(next).ok();
    let next = next.filter(|next| next.origin() == base.origin());
    match next.as_ref().map(|next| &next[Position::BeforePath..]) {
        // Browsers take what follows two slashes for another host.
        Some(next) if !next.starts_with("//") => next.into(),
        _ => "/".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pages_of_the_app_come_next() {
        for (next, expected) in [
            ("/orders?a=1#b", "/orders?a=1#b"),
            ("", "/"),
            ("a", "/a"),
            ("//evil.example/a", "/"),
            ("/\\evil.example", "/"),
            ("\\\\evil.example", "/"),
            ("https://evil.example", "/"),
            ("javascript:alert(1)", "/"),
            ("/.//evil.example", "/"),
            ("/\t/evil.example", "/"),
            ("/a\r\nset-cookie: b", "/aset-cookie:%20b"),
        ] {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("next", next)
                .finish();
            assert_eq!(next_page(Some(&query)), expected, "{next:?}");
        }
        assert_eq!(next_page(None), "/");
    }

    #[test]
    fn only_known_roles_have_rights() {
        let roles = ["staff".to_string(), "customer".to_string()];
        let caller = |role: &str, via: &Via| Identity {
            user: User {
                id: "a".into(),
                email: "a@a.example".into(),
                role: role.into(),
            },
            via: via.clone(),
        };
        let staff = Audience::Roles(vec!["staff".into()]);
        let old = Audience::Roles(vec!["old".into()]);
        let via = Via::Browser;
        for (audience, role, expected) in [
            (&Audience::Public, None, Ok(false)),
            (&Audience::Public, Some("staff"), Ok(true)),
            (&Audience::Public, Some("old"), Ok(false)),
            (&Audience::User, None, Err(Refusal::SignIn)),
            (&Audience::User, Some("customer"), Ok(true)),
            (&Audience::User, Some("old"), Err(Refusal::Role)),
            (&staff, None, Err(Refusal::SignIn)),
            (&staff, Some("staff"), Ok(true)),
            (&staff, Some("customer"), Err(Refusal::Role)),
            (&old, Some("old"), Err(Refusal::Role)),
        ] {
            let found = admit(audience, None, &roles, role.map(|role| caller(role, &via)));
            assert_eq!(found.map(|found| found.is_some()), expected, "{role:?}");
        }

        // A token needs the scope, and then can do no more than its user.
        let token = Via::Token(vec!["a:read".into(), "a:old".into()]);
        for (audience, scope, role, expected) in [
            (&Audience::Public, None, "staff", Err(Refusal::Token)),
            (&Audience::User, None, "staff", Err(Refusal::Token)),
            (
                &Audience::Public,
                Some("a:write"),
                "staff",
                Err(Refusal::Scope("a:write".into())),
            ),
            (&Audience::Public, Some("a:read"), "staff", Ok(true)),
            (&Audience::Public, Some("a:read"), "old", Ok(false)),
            (&Audience::User, Some("a:read"), "customer", Ok(true)),
            (&staff, Some("a:read"), "customer", Err(Refusal::Role)),
            (&staff, Some("a:read"), "staff", Ok(true)),
        ] {
            let found = admit(audience, scope, &roles, Some(caller(role, &token)));
            assert_eq!(
                found.map(|found| found.is_some()),
                expected,
                "{scope:?} {role}"
            );
        }
    }

    #[test]
    fn cookies_are_as_safe_as_the_address_allows() {
        let public = Address::parse(Some("https://a.example")).unwrap();
        let expected = "__Host-session=x; Path=/; Max-Age=1; HttpOnly; SameSite=Lax; Secure";
        assert_eq!(cookie(&public, "shop", "x", 1), expected);
        let expected = "session-shop=x; Path=/; Max-Age=1; HttpOnly; SameSite=Lax";
        assert_eq!(cookie(&Address::Local, "shop", "x", 1), expected);

        let mut headers = HeaderMap::new();
        for cookies in ["a=1; session-shop2=2", "session-shop=3;b=4"] {
            headers.append(header::COOKIE, cookies.parse().unwrap());
        }
        assert_eq!(session(&headers, "session-shop"), Some(hash("3")));
        assert_eq!(session(&headers, "session"), None);
    }
}
