//! Who is signed in, and the server's own pages below `/auth/`.

use std::sync::Arc;

use app_data::{Folder, Hash, LONGEST_SESSION, User, Users};
use aws_lc_rs::{digest, rand};
use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, Response, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use url::{Position, Url};

use crate::address::{Address, names_its_page};
use crate::app::Audience;
use crate::http::{Server, error, json_response, not_found, wrong_method, wrong_origin};
use crate::log::log;
use crate::{Result, needs_data};

/// Followed by the secret.
pub const LINK: &str = "/auth/link/";
pub const SIGN_IN: &str = "/auth/sign-in";
const SIGN_OUT: &str = "/auth/sign-out";
const USER: &str = "/auth/user";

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
pub fn hash(secret: &str) -> Hash {
    let hash = digest::digest(&digest::SHA256, secret.as_bytes());
    hash.as_ref().try_into().expect("has 32 bytes")
}

pub struct Auth {
    /// `None` if the app declares no roles, and so has no users.
    users: Option<Arc<Users>>,
    roles: Vec<String>,
}

impl Auth {
    pub fn start(roles: &[String], data: Option<&Folder>) -> Result<Self> {
        let users = match roles {
            [] => None,
            _ => Some(data.ok_or_else(needs_data)?.users()?.into()),
        };
        Ok(Self {
            users,
            roles: roles.to_vec(),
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

fn session(headers: &HeaderMap, name: &str) -> Option<Hash> {
    let all = headers.get_all(header::COOKIE).iter();
    let mut cookies = all
        .filter_map(|all| all.to_str().ok())
        .flat_map(|all| all.split(';'));
    let value = cookies.find_map(|one| {
        let (given, value) = one.trim().split_once('=')?;
        (given == name).then_some(value)
    })?;
    Some(hash(value))
}

/// Why somebody may not call an endpoint.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    SignIn,
    Role,
}

impl Refusal {
    pub fn response(self) -> Response<Body> {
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
        };
        error(status, code, message)
    }
}

/// Returns the user as the handler may see them. A role that this version of the
/// app does not have gives no rights at all.
pub fn admit(
    audience: &Audience,
    roles: &[String],
    user: Option<User>,
) -> std::result::Result<Option<User>, Refusal> {
    let is_known = |user: &User| roles.contains(&user.role);
    let allowed = match audience {
        Audience::Public => return Ok(user.filter(is_known)),
        Audience::User => roles,
        Audience::Roles(allowed) => allowed,
    };
    let user = user.ok_or(Refusal::SignIn)?;
    match is_known(&user) && allowed.contains(&user.role) {
        true => Ok(Some(user)),
        false => Err(Refusal::Role),
    }
}

type Answer = std::result::Result<Response<Body>, Response<Body>>;

fn failed(problem: &str) -> Response<Body> {
    log!("users cannot be read or changed: {problem}");
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    error(status, "internal", "Internal error")
}

/// Writes wait for the disk.
async fn blocking<T: Send + 'static>(
    users: &Arc<Users>,
    work: impl FnOnce(&Users) -> Result<T> + Send + 'static,
) -> std::result::Result<T, Response<Body>> {
    let users = users.clone();
    let done = tokio::task::spawn_blocking(move || work(&users)).await;
    let done = done.unwrap_or_else(|_| Err("the task failed".into()));
    done.map_err(|problem| failed(&problem))
}

impl Server {
    fn auth(&self) -> &Auth {
        &self.endpoints.auth
    }

    fn cookie_name(&self) -> String {
        cookie_name(&self.address, &self.app().name)
    }

    /// Who sent a request, as their browser says. Looked up every time, so that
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
                    log!("the use of a session cannot be noted: {problem}");
                }
            });
        }
        Ok(Some(user))
    }

    /// For development and tests, where nobody proves who they are. Makes the user,
    /// and returns a `set-cookie` header with a new session.
    pub fn sign_in_as(&self, user: &User) -> Result<HeaderValue> {
        let users = self.auth().users.as_ref();
        let users = users.ok_or("the app has no users, because app.config.ts declares no roles")?;
        let (secret, now) = (secret(), now());
        users.put(user, now)?;
        users.add_session(&hash(&secret), &user.id, now)?;
        Ok(self.session_cookie(&secret))
    }

    fn session_cookie(&self, secret: &str) -> HeaderValue {
        cookie(&self.address, &self.app().name, secret, LONGEST_SESSION)
    }

    /// Everything below `/auth/`.
    pub(crate) async fn auth_page(&self, request: &Parts) -> Response<Body> {
        let Some(users) = &self.auth().users else {
            return not_found();
        };
        let answer = match request.uri.path() {
            USER => self.who(request),
            SIGN_OUT => self.sign_out(users, request).await,
            SIGN_IN => match request.method {
                Method::GET | Method::HEAD => Ok(self.page(
                    StatusCode::OK,
                    "Sign in",
                    "<p>Open the link that you were given.</p>",
                )),
                _ => Err(wrong_method("GET, HEAD")),
            },
            path => match path.strip_prefix(LINK) {
                Some(secret) => self.link(users, &request.method, secret).await,
                None => Err(not_found()),
            },
        };
        let mut response = answer.unwrap_or_else(|refusal| refusal);
        let no_store = HeaderValue::from_static("no-store");
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, no_store);
        response
    }

    /// For the front end.
    fn who(&self, request: &Parts) -> Answer {
        if request.method != Method::GET {
            return Err(wrong_method("GET"));
        }
        let user = self.user(&request.method, &request.headers)?;
        let user = admit(&Audience::Public, &self.auth().roles, user);
        let user = user.map_err(Refusal::response)?;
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
        let cookie = cookie(&self.address, &self.app().name, "", 0);
        response.headers_mut().insert(header::SET_COOKIE, cookie);
        Ok(response)
    }

    /// Opening a link changes nothing, because mail filters and previews do that
    /// too.
    async fn link(&self, users: &Arc<Users>, method: &Method, link: &str) -> Answer {
        let link = hash(link);
        let gone = || {
            self.page(
                StatusCode::GONE,
                "This link does not work any more",
                "<p>Links work once, and only for some time. Ask for a new one.</p>",
            )
        };
        match *method {
            Method::GET | Method::HEAD => {
                let email = users.find_link(&link, now()).map_err(|e| failed(&e))?;
                let email = email.ok_or_else(gone)?;
                let email = escape(&email);
                let form = format!(
                    "<p>You will be signed in as <strong>{email}</strong>.</p>
<form method=\"post\"><button>Sign in</button></form>"
                );
                Ok(self.page(StatusCode::OK, "Sign in", &form))
            }
            Method::POST => {
                let (id, secret) = (new_id(), secret());
                let session = hash(&secret);
                let use_link = move |users: &Users| users.use_link(&link, &id, &session, now());
                if !blocking(users, use_link).await? {
                    return Err(gone());
                }
                let mut response = go_to("/");
                let cookie = self.session_cookie(&secret);
                response.headers_mut().insert(header::SET_COOKIE, cookie);
                Ok(response)
            }
            _ => Err(wrong_method("GET, HEAD, POST")),
        }
    }

    /// `body` is HTML.
    pub fn page(&self, status: StatusCode, title: &str, body: &str) -> Response<Body> {
        let app = escape(&self.app().name);
        let html = format!(
            "<!doctype html>
<html lang=\"en\">
<head>
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width\">
<title>{title} - {app}</title>
<style>{}</style>
</head>
<body>
<main>
<p class=\"app\">{app}</p>
<h1>{title}</h1>
{body}
</main>
</body>
</html>
",
            include_str!("auth/page.css")
        );
        let mut response = Response::new(Body::from(html));
        *response.status_mut() = status;
        let html = HeaderValue::from_static("text/html; charset=utf-8");
        response.headers_mut().insert(header::CONTENT_TYPE, html);
        response
    }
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

/// For text between tags, and in quotes.
pub fn escape(text: &str) -> String {
    let mut safe = String::new();
    for c in text.chars() {
        match c {
            '&' => safe += "&amp;",
            '<' => safe += "&lt;",
            '>' => safe += "&gt;",
            '"' => safe += "&quot;",
            '\'' => safe += "&#39;",
            c => safe.push(c),
        }
    }
    safe
}

/// Where to go after signing in, from the `next` in a query. Only to a place in the
/// app, since anyone can make such a link.
pub fn next_page(query: Option<&str>) -> String {
    let base = Url::parse("http://app.invalid").expect("is an address");
    let pairs = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    let next = pairs.into_iter().find(|(name, _)| name == "next");
    let next = next.and_then(|(_, next)| base.join(&next).ok());
    // As the parser understood it, so that browsers cannot read it in another way.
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
        let user = |role: &str| {
            Some(User {
                id: "a".into(),
                email: "a@a.example".into(),
                role: role.into(),
            })
        };
        let staff = Audience::Roles(vec!["staff".into()]);
        let old = Audience::Roles(vec!["old".into()]);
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
            let found = admit(audience, &roles, role.and_then(user));
            assert_eq!(found.map(|user| user.is_some()), expected, "{role:?}");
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
