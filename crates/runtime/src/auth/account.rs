//! The page on which users manage their own account.

use std::sync::Arc;

use app_data::{Hash, User, Users};
use axum::body::Body;
use axum::http::header;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;

use super::Change;
use super::pages::{Form, alert, button, escape, new_password_fields, password_field};
use super::tokens::{RECENT, ends, named};
use super::webauthn::decode;
use super::with::{WITH, add_check};
use super::{
    ACCOUNT, AGENTS, Answer, Client, EMAIL, SIGN_IN, blocking, failed, go_to, now, session,
};
use crate::Result;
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
                    Some("passkey") => {
                        "<p role=\"status\">The passkey is added. You can sign in with it from now on.</p>\n"
                    }
                    Some("added") => {
                        "<p role=\"status\">The account is added. You can sign in with it from now on.</p>\n"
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
            "password" if self.auth().password => {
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
                let ends = ends(&form);
                let audited = Change {
                    user: user.id.clone(),
                    action: "password.change",
                    detail: None,
                };
                let change =
                    move |users: &Users| users.set_password(&user.id, &password, &current, ends);
                self.audited(users, audited, change, |_| true).await?;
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
                    let audited = Change {
                        user: user.id.clone(),
                        action: "token.remove",
                        detail: None,
                    };
                    let end = move |users: &Users| users.end_token_of(&user.id, &given);
                    self.audited(users, audited, end, |_| true).await?;
                }
                Ok(go_to(ACCOUNT))
            }
            "remove-linked" => {
                let provider = form.get("id").to_string();
                let linked = users.identities(&user.id).map_err(|e| failed(&e))?;
                let providers = self.auth().providers.all();
                let others = linked.iter().filter(|one| {
                    let is_offered = providers.iter().any(|known| known.issuer == one.provider);
                    one.provider != provider && is_offered
                });
                if others.count() == 0 && !self.has_other_way(users, &user, false)? {
                    let problem = "This is your only way to sign in. Add another one first";
                    let note = alert(Some(problem));
                    let status = StatusCode::CONFLICT;
                    return self.account_page(users, &user, &current, status, &note);
                }
                let audited = Change {
                    user: user.id.clone(),
                    action: "linked.remove",
                    detail: Some(provider.clone()),
                };
                let remove = move |users: &Users| users.remove_identity(&user.id, &provider);
                self.audited(users, audited, remove, |_| true).await?;
                Ok(go_to(ACCOUNT))
            }
            "remove-passkey" => {
                let Some(passkey) = decode(form.get("id")) else {
                    return Ok(go_to(ACCOUNT));
                };
                let passkeys = users.passkeys(&user.id).map_err(|e| failed(&e))?;
                let others = passkeys.iter().filter(|one| one.id != passkey).count();
                if others == 0 && !self.has_other_way(users, &user, true)? {
                    let problem = "This is your only way to sign in. Add another one first";
                    let note = alert(Some(problem));
                    let status = StatusCode::CONFLICT;
                    return self.account_page(users, &user, &current, status, &note);
                }
                let audited = Change {
                    user: user.id.clone(),
                    action: "passkey.remove",
                    detail: None,
                };
                let remove = move |users: &Users| users.remove_passkey(&user.id, &passkey);
                self.audited(users, audited, remove, |_| true).await?;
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

    /// Whether the user can sign in with a password, or else with linked accounts
    /// if `linked` is true, or else with passkeys.
    fn has_other_way(
        &self,
        users: &Users,
        user: &User,
        linked: bool,
    ) -> std::result::Result<bool, axum::http::Response<Body>> {
        let found = users.find_password(&user.email).map_err(|e| failed(&e))?;
        let has_password = found.is_some_and(|(_, password)| password.is_some());
        if has_password && self.auth().password {
            return Ok(true);
        }
        if linked {
            let all = users.identities(&user.id).map_err(|e| failed(&e))?;
            let providers = self.auth().providers.all();
            let offered =
                |one: &app_data::Linked| providers.iter().any(|known| known.issuer == one.provider);
            return Ok(all.iter().any(offered));
        }
        let passkeys = users.passkeys(&user.id).map_err(|e| failed(&e))?;
        Ok(self.auth().passkeys && !passkeys.is_empty())
    }

    /// A part of the account page. Empty if the app has no other providers.
    fn linked_list(&self, users: &Users, user: &User, current: &Hash) -> Result<String> {
        let providers = self.auth().providers.all();
        let linked = users.identities(&user.id)?;
        if providers.is_empty() && linked.is_empty() {
            return Ok(String::new());
        }
        let is_recent = users.is_newer(current, now() - RECENT)?;
        let remove = |issuer: &str| button("remove-linked", &escape(issuer), "Remove");
        let mut rows = String::new();
        for provider in providers {
            let label = escape(&provider.label);
            rows += &match linked.iter().find(|one| one.provider == provider.issuer) {
                Some(one) => format!(
                    "<li><span>{label}<br><small>{}</small></span> {}</li>\n",
                    escape(&one.email),
                    remove(&one.provider),
                ),
                None if is_recent => format!(
                    "<li><span>{label}</span> <a href=\"{WITH}{}?add={}\">Add</a></li>\n",
                    provider.name,
                    add_check(current)
                ),
                None => format!(
                    "<li><span>{label}</span> <a href=\"{SIGN_IN}?next={ACCOUNT}\">Sign in again to add</a></li>\n"
                ),
            };
        }
        // Of providers that the app no longer offers.
        for one in &linked {
            if !providers.iter().any(|known| known.issuer == one.provider) {
                rows += &format!(
                    "<li><span>{}<br><small>{}</small></span> {}</li>\n",
                    escape(&one.provider),
                    escape(&one.email),
                    remove(&one.provider),
                );
            }
        }
        Ok(format!(
            "<h2>Accounts you sign in with</h2>\n<ul>\n{rows}</ul>\n"
        ))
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
            _ if !self.auth().password => String::new(),
            (true, _) => format!(
                "<form method=\"post\" action=\"{ACCOUNT}\">
<input type=\"text\" name=\"email\" value=\"{}\" autocomplete=\"username\" readonly hidden>
{}{}{}<button name=\"action\" value=\"password\">Change the password</button>
</form>",
                escape(&user.email),
                password_field("Current password"),
                new_password_fields(),
                self.ends_question(users, &user.id)
                    .map_err(|e| failed(&e))?,
            ),
            (false, Some(_)) => {
                format!("<p>You have none. <a href=\"{EMAIL}\">Get a link to choose one</a></p>")
            }
            (false, None) => {
                "<p>You have none. Ask whoever runs this app for a link to choose one.</p>".into()
            }
        };
        let password = match password.is_empty() {
            true => password,
            false => format!("<h2>Password</h2>\n{password}\n"),
        };
        let linked = self.linked_list(users, user, current);
        let linked = linked.map_err(|e| failed(&e))?;
        let is_recent = users.is_newer(current, now() - RECENT);
        let is_recent = is_recent.map_err(|e| failed(&e))?;
        let passkeys = self.passkey_list(users, user, is_recent);
        let passkeys = passkeys.map_err(|e| failed(&e))?;
        let tokens = self.token_list(users, user).map_err(|e| failed(&e))?;
        let agents = match self.has_agents() {
            true => format!(
                "<h2>Connected agents</h2>\n<p><a href=\"{AGENTS}\">See and change what your agents can do</a></p>\n"
            ),
            false => String::new(),
        };
        let body = format!(
            "{note}<p>You are signed in as <strong>{}</strong>.</p>
{}
{password}{passkeys}{linked}<h2>Where you are signed in</h2>
<ul>
{rows}</ul>
{end_others}
{tokens}{agents}<p><a href=\"/\">Back to the app</a></p>",
            escape(&user.email),
            button("sign-out", "", "Sign out"),
        );
        Ok(self.page(status, "Your account", &body))
    }
}
