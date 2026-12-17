//! Signing in without a password. Only development has this.

use app_data::User;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::SET_COOKIE;
use axum::http::{Method, Response, StatusCode};
use runtime::{SIGN_IN, Server, error, escape, go_to, next_page};

/// The same every time, so that `seed.ts` can give them data.
pub fn user(name: &str, role: &str) -> User {
    User {
        id: format!("dev-{name}"),
        email: format!("{name}@dev.test"),
        role: role.into(),
    }
}

/// Adds to the page of a finished app. The caller has checked where the request
/// comes from.
pub fn answer(server: &Server, request: &Request) -> Option<Response<Body>> {
    let roles = &server.app().roles;
    if request.uri().path() != SIGN_IN || roles.is_empty() {
        return None;
    }
    let query = request.uri().query();
    let next = next_page(query);
    if *request.method() != Method::POST {
        let encoded: String = url::form_urlencoded::byte_serialize(next.as_bytes()).collect();
        let buttons = roles.iter().map(|role| {
            let email = escape(&user(role, role).email);
            format!(
                "<form method=\"post\" action=\"{SIGN_IN}?role={role}&amp;next={encoded}\"><p><button>{email}</button></p></form>\n"
            )
        });
        let buttons: String = buttons.collect();
        let form = server.sign_in_form(&next, "", None);
        let body = format!(
            "<p>Only <code>dev</code> has these buttons.</p>\n{buttons}<h2>As in the finished app</h2>\n{form}"
        );
        return Some(server.page(StatusCode::OK, "Sign in", &body));
    }
    let pairs = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    let given = pairs.into_iter().find(|(name, _)| name == "role");
    // The form sends no role, and goes on to the app.
    let (_, given) = given?;
    let Some(role) = roles.iter().find(|role| **role == given) else {
        let message = "The app has no such role";
        return Some(error(StatusCode::BAD_REQUEST, "invalid_input", message));
    };
    Some(match server.sign_in_as(&user(role, role)) {
        Ok(cookie) => {
            let mut response = go_to(&next);
            response.headers_mut().insert(SET_COOKIE, cookie);
            response
        }
        Err(problem) => {
            let status = StatusCode::INTERNAL_SERVER_ERROR;
            error(status, "internal", &problem)
        }
    })
}
