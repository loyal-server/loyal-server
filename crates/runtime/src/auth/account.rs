//! The page on which users manage their own account.

use std::sync::Arc;

use app_data::{Hash, User, Users};
use axum::body::Body;
use axum::http::header;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;

use super::pages::{Form, alert, button, escape, new_password_fields, password_field};
use super::tokens::named;
use super::{ACCOUNT, Answer, Client, EMAIL, SIGN_IN, blocking, failed, go_to, now, session};
use crate::http::{Server, wrong_method};

impl Server {
    pub(super) async fn account(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Answer {
        let user = self.user(&request.method, &request.headers)?;
        let session = session(&request.headers, &self.cookie_name());
        let Some((user, current)) = user.zip(session) else {
            return Ok(go_to(&format!("{SIGN_IN}?next={ACCOUNT}")));
        };
        match request.method {
            Method::GET | Method::HEAD => {
                let note = match request.uri.query() {
                    Some("changed") => {
                        "<p role=\"status\">Your password is changed. You are signed out everywhere else.</p>\n"
                    }
                    _ => "",
                };
                self.account_page(users, &user, &current, StatusCode::OK, note)
            }
            Method::POST => {
                let form = self.form(request, body).await?;
                self.change_account(users, user, current, form, client)
                    .await
            }
            _ => Err(wrong_method("GET, HEAD, POST")),
        }
    }

    async fn change_account(
        &self,
        users: &Arc<Users>,
        user: User,
        current: Hash,
        form: Form,
        client: Client,
    ) -> Answer {
        match form.get("action") {
            "password" => {
                let check = self.check_password(users, &user.email, form.get("password"), client);
                let refused = match check.await? {
                    Err((status, problem)) => Some((status, problem)),
                    Ok(_) => {
                        let problem = self.password_problem(&form, &user.email);
                        problem.map(|problem| (StatusCode::UNPROCESSABLE_ENTITY, problem))
                    }
                };
                if let Some((status, problem)) = refused {
                    let note = alert(Some(&problem));
                    return self.account_page(users, &user, &current, status, &note);
                }
                let password = self.hash_password(form.get("new")).await?;
                let ends_tokens = form.get("tokens") == "end";
                let change = move |users: &Users| {
                    users.set_password(&user.id, &password, &current, ends_tokens)
                };
                blocking(users, change).await?;
                Ok(go_to(&format!("{ACCOUNT}?changed")))
            }
            "sign-out" => {
                blocking(users, move |users| users.end_session(&current)).await?;
                let mut response = go_to("/");
                let headers = response.headers_mut();
                headers.insert(header::SET_COOKIE, self.no_cookie());
                Ok(response)
            }
            "end" => {
                if let Some(given) = named(&form) {
                    let end = move |users: &Users| users.end_session_of(&user.id, &given);
                    blocking(users, end).await?;
                }
                Ok(go_to(ACCOUNT))
            }
            "end-token" => {
                if let Some(given) = named(&form) {
                    let end = move |users: &Users| users.end_token_of(&user.id, &given);
                    blocking(users, end).await?;
                }
                Ok(go_to(ACCOUNT))
            }
            "end-others" => {
                let end = move |users: &Users| users.end_others(&user.id, &current);
                blocking(users, end).await?;
                Ok(go_to(ACCOUNT))
            }
            _ => Ok(go_to(ACCOUNT)),
        }
    }

    /// `note` is HTML.
    fn account_page(
        &self,
        users: &Users,
        user: &User,
        current: &Hash,
        status: StatusCode,
        note: &str,
    ) -> Answer {
        let sessions = users.sessions(&user.id, now()).map_err(|e| failed(&e))?;
        let has_password = users.find_password(&user.email).map_err(|e| failed(&e))?;
        let has_password = has_password.is_some_and(|(_, password)| password.is_some());
        let others = sessions.iter().any(|one| one.hash != *current);
        let rows = sessions.iter().map(|one| {
            let browser = match one.browser.as_str() {
                "" => "Unknown browser",
                browser => browser,
            };
            let (browser, used) = (escape(browser), escape(&one.used));
            let end = match one.hash == *current {
                true => "<span>This one</span>".into(),
                false => button("end", &BASE64_URL_SAFE_NO_PAD.encode(one.hash), "End"),
            };
            format!("<li><span>{browser}<br><small>Last used {used}</small></span> {end}</li>\n")
        });
        let rows: String = rows.collect();
        let end_others = match others {
            true => button("end-others", "", "End all others"),
            false => String::new(),
        };
        let password = match (has_password, &self.endpoints.auth.mail.post) {
            (true, _) => format!(
                "<form method=\"post\" action=\"{ACCOUNT}\">
<input type=\"text\" name=\"email\" value=\"{}\" autocomplete=\"username\" readonly hidden>
{}{}{}<button name=\"action\" value=\"password\">Change the password</button>
</form>",
                escape(&user.email),
                password_field("Current password"),
                new_password_fields(),
                self.token_question(users, &user.id)
                    .map_err(|e| failed(&e))?,
            ),
            (false, Some(_)) => {
                format!("<p>You have none. <a href=\"{EMAIL}\">Get a link to choose one</a></p>")
            }
            (false, None) => {
                "<p>You have none. Ask whoever runs this app for a link to choose one.</p>".into()
            }
        };
        let tokens = self.token_list(users, user).map_err(|e| failed(&e))?;
        let body = format!(
            "{note}<p>You are signed in as <strong>{}</strong>.</p>
{}
<h2>Password</h2>
{password}
<h2>Where you are signed in</h2>
<ul>
{rows}</ul>
{end_others}
{tokens}<p><a href=\"/\">Back to the app</a></p>",
            escape(&user.email),
            button("sign-out", "", "Sign out"),
        );
        Ok(self.page(status, "Your account", &body))
    }
}
