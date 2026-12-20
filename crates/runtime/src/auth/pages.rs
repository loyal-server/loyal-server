//! HTML for the server's own pages. They work without scripts.

use axum::body::Body;
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::{Response, StatusCode};
use url::form_urlencoded;

use super::password::SHORTEST;
use super::{ACCOUNT, EMAIL, SIGN_IN};
use crate::app::SignUp;
use crate::http::Server;
use crate::theme;

/// The fields that a page has sent.
pub struct Form(Vec<(String, String)>);

impl Form {
    pub fn parse(body: &[u8]) -> Self {
        Self(form_urlencoded::parse(body).into_owned().collect())
    }

    /// Of a field that can be there many times.
    pub fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        let all = self.0.iter().filter(move |(given, _)| given == name);
        all.map(|(_, value)| value.as_str())
    }

    /// Empty if it is missing.
    pub fn get(&self, name: &str) -> &str {
        let found = self.0.iter().find(|(given, _)| given == name);
        found.map_or("", |(_, value)| value)
    }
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

/// What went wrong, which screen readers say at once.
pub fn alert(problem: Option<&str>) -> String {
    problem.map_or(String::new(), |problem| {
        format!(
            "<p class=\"problem\" role=\"alert\">{}</p>\n",
            escape(problem)
        )
    })
}

/// `more` has further attributes.
fn field(name: &str, label: &str, more: &str) -> String {
    format!(
        "<label for=\"{name}\">{label}</label>\n<input id=\"{name}\" name=\"{name}\" required {more}>\n"
    )
}

/// `autocomplete` tells password managers what this is.
pub fn address_field(value: &str) -> String {
    let value = escape(value);
    let more =
        format!("type=\"email\" autocomplete=\"username\" maxlength=\"254\" value=\"{value}\"");
    field("email", "Email address", &more)
}

pub fn password_field(label: &str) -> String {
    let more = "type=\"password\" autocomplete=\"current-password\"";
    field("password", label, more)
}

pub fn new_password_fields() -> String {
    let more = format!("type=\"password\" autocomplete=\"new-password\" minlength=\"{SHORTEST}\"");
    let hint = format!("New password, at least {SHORTEST} characters");
    field("new", &hint, &more) + &field("again", "The same once more", &more)
}

/// Such as "Firefox on Windows". Only words from here, so nobody can write something
/// into somebody's list of sessions.
pub fn browser(headers: &HeaderMap) -> String {
    let agent = headers.get(header::USER_AGENT);
    let agent = agent.and_then(|agent| agent.to_str().ok()).unwrap_or("");
    // Most also name others that they are like, so the order matters.
    let find = |list: &[(&str, &'static str)]| {
        let found = list.iter().find(|(part, _)| agent.contains(part));
        found.map(|(_, name)| *name)
    };
    let browser = find(&[
        ("Edg", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("FxiOS/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("CriOS/", "Chrome"),
        ("Safari/", "Safari"),
    ]);
    let system = find(&[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("CrOS", "ChromeOS"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux"),
    ]);
    match (browser, system) {
        (Some(browser), Some(system)) => format!("{browser} on {system}"),
        (Some(one), None) | (None, Some(one)) => one.into(),
        (None, None) => String::new(),
    }
}

impl Server {
    /// `body` is HTML.
    pub fn page(&self, status: StatusCode, title: &str, body: &str) -> Response<Body> {
        let app = escape(&self.app().name);
        let theme = self.endpoints.theme.page();
        let html = format!(
            "<!doctype html>
<html lang=\"en\">
<head>
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width\">
<title>{title} - {app}</title>
<style>{}{}{}</style>
<script src=\"{}\"></script>
</head>
<body>
<main>
{}<p class=\"app\">{app}</p>
<h1>{title}</h1>
{body}
</main>
</body>
</html>
",
            include_str!("page.css"),
            theme.css,
            self.endpoints.auth.style,
            theme::SCRIPT,
            theme.logo,
        );
        let mut response = Response::new(Body::from(html));
        *response.status_mut() = status;
        let html = HeaderValue::from_static("text/html; charset=utf-8");
        response.headers_mut().insert(header::CONTENT_TYPE, html);
        response
    }

    /// Goes to `next` after signing in.
    pub fn sign_in_form(&self, next: &str, email: &str, problem: Option<&str>) -> String {
        let auth = &self.endpoints.auth;
        let link = |text: &str| format!("<p><a href=\"{EMAIL}\">{text}</a></p>");
        let more = match (&auth.mail.post, auth.sign_up, auth.password) {
            (Some(_), SignUp::Open, true) => link("Create an account, or choose a new password"),
            (Some(_), SignUp::Invited, true) => link("Choose a new password"),
            (Some(_), SignUp::Open, false) => link("Create an account, or get a link to sign in"),
            (Some(_), SignUp::Invited, false) => link("Get a link to sign in"),
            (None, _, true) => "<p>If you have forgotten your password, ask whoever runs this app for a new link.</p>".into(),
            (None, _, false) => String::new(),
        };
        let encoded: String = form_urlencoded::byte_serialize(next.as_bytes()).collect();
        let buttons =
            self.provider_buttons(&format!("next={encoded}")) + &self.passkey_button(next);
        let password = match auth.password {
            true => format!(
                "<form method=\"post\" action=\"{SIGN_IN}\">
<input type=\"hidden\" name=\"next\" value=\"{}\">
{}{}<button>Sign in</button>
</form>
",
                escape(next),
                address_field(email),
                password_field("Password"),
            ),
            false => String::new(),
        };
        let or = match password.is_empty() || buttons.is_empty() {
            true => "",
            false => "<p class=\"or\">or</p>\n",
        };
        format!("{}{password}{or}{buttons}{more}", alert(problem))
    }

    pub fn email_form(&self, email: &str, problem: Option<&str>) -> String {
        let auth = &self.endpoints.auth;
        let hint = match (auth.sign_up, auth.password) {
            (SignUp::Open, true) => {
                "We send you a link to create an account, or to choose a new password if you have one."
            }
            (SignUp::Invited, true) => "We send you a link to choose a new password.",
            (SignUp::Open, false) => {
                "We send you a link to create an account, or to sign in if you have one."
            }
            (SignUp::Invited, false) => "We send you a link to sign in.",
        };
        format!(
            "{}<p>{hint}</p>
<form method=\"post\" action=\"{EMAIL}\">
{}<button>Send the link</button>
</form>
<p><a href=\"{SIGN_IN}\">Back</a></p>",
            alert(problem),
            address_field(email),
        )
    }
}

/// What following a link does, for an account that is new or not.
pub fn what_happens(is_new: bool) -> &'static str {
    match is_new {
        true => "This creates your account.",
        false => "You will be signed out everywhere else.",
    }
}

/// For somebody who has opened a link from an email.
/// `more` is HTML.
pub fn choose_password_form(
    email: &str,
    is_new: bool,
    more: &str,
    problem: Option<&str>,
) -> String {
    let email = escape(email);
    // The hidden field tells password managers whose password it is.
    format!(
        "{}<p>For <strong>{email}</strong>. {}</p>
<form method=\"post\">
<input type=\"text\" name=\"email\" value=\"{email}\" autocomplete=\"username\" readonly hidden>
{}{more}<button>Save and sign in</button>
</form>",
        alert(problem),
        what_happens(is_new),
        new_password_fields(),
    )
}

/// A form on the account page with nothing but a button. `value` can be used in HTML.
pub fn button(action: &str, value: &str, label: &str) -> String {
    format!(
        "<form method=\"post\" action=\"{ACCOUNT}\"><input type=\"hidden\" name=\"id\" value=\"{value}\"><button name=\"action\" value=\"{action}\">{label}</button></form>"
    )
}
