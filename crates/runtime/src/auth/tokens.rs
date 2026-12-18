//! API tokens, with which programs act for a user. They are made on the account page.

use std::sync::Arc;

use app_data::{Ends, Hash, NewToken, User, Users};
use axum::body::Body;
use axum::http::header::{self, HeaderMap};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;

use super::Change;
use super::pages::{Form, alert, button, escape, password_field};
use super::{
    ACCOUNT, Answer, Client, DAY, Identity, NEW_TOKEN, SIGN_IN, Via, admits, failed, go_to, hash,
    now, secret, session,
};
use crate::Result;
use crate::app::App;
use crate::http::{Server, wrong_method};
use crate::log::log_warn;

/// Of one user. Each is a row on the account page.
const MOST: usize = 50;
const LONGEST_NAME: usize = 100;
/// Days until a token ends, and what people see.
pub(super) const TIMES: [(i64, &str); 4] = [
    (7, "7 days"),
    (30, "30 days"),
    (90, "90 days"),
    (365, "1 year"),
];
pub(super) const USUAL: i64 = 90;
/// Seconds after signing in without being asked for the password again.
pub(super) const RECENT: i64 = 10 * 60;

/// The token that a request carries. Other kinds of `Authorization` are not for us:
/// a proxy can ask for a password of its own.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let all = headers.get_all(header::AUTHORIZATION).iter();
    let mut all = all.filter_map(|one| one.to_str().ok());
    all.find_map(|one| {
        let (kind, token) = one.trim().split_once(' ')?;
        kind.eq_ignore_ascii_case("bearer").then(|| token.trim())
    })
}

/// The scopes with which somebody with this role could do anything, and what they
/// mean.
fn offered<'a>(app: &'a App, role: &str) -> Vec<(&'a str, &'a str)> {
    let scopes = app.scopes.iter().filter(|(name, _)| {
        let mut endpoints = app.endpoints.iter();
        endpoints.any(|endpoint| {
            endpoint.scope.as_ref() == Some(*name) && admits(&endpoint.access, &app.roles, role)
        })
    });
    let scopes = scopes.map(|(name, scope)| (name.as_str(), scope.description.as_str()));
    scopes.collect()
}

impl Server {
    /// Whom a token acts for. `None` if it is not valid.
    pub(super) fn token_caller(&self, users: &Arc<Users>, token: &str) -> Result<Option<Identity>> {
        if !self.auth().tokens {
            return Ok(None);
        }
        let (token, now) = (hash(token), now());
        let Some((user, scopes, is_stale)) = users.find_token(&token, now)? else {
            return Ok(None);
        };
        if is_stale {
            let users = users.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(problem) = users.touch_token(&token, now) {
                    log_warn!("the use of a token cannot be noted: {problem}");
                }
            });
        }
        let via = Via::Token(scopes);
        Ok(Some(Identity { user, via }))
    }

    /// The name of the app makes it possible to find lost ones, and to see what they
    /// are for.
    fn new_token(&self, name: &str, scopes: Vec<String>, days: i64) -> (String, NewToken) {
        let token = format!("{}_{}", self.app().name, secret());
        let new = NewToken {
            hash: hash(&token),
            name: name.into(),
            scopes,
            ends: now() + days * DAY,
        };
        (token, new)
    }

    /// For tests, where nobody proves who they are. Makes the user too.
    pub fn token_as(&self, user: &User, scopes: &[String]) -> Result<String> {
        let users = match &self.auth().users {
            Some(users) if self.auth().tokens => users,
            _ => {
                return Err(
                    "the app has no tokens. In app.config.ts, \"signIn\" needs tokens: true".into(),
                );
            }
        };
        if scopes.is_empty() {
            return Err("a token needs at least one scope".into());
        }
        let is_unknown = |name: &&String| !self.app().scopes.contains_key(*name);
        if let Some(name) = scopes.iter().find(is_unknown) {
            return Err(format!("the app has no scope \"{name}\""));
        }
        users.put(user, now())?;
        let (token, new) = self.new_token("test", scopes.to_vec(), 1);
        users.add_token(&new, &user.id, now())?;
        Ok(token)
    }

    /// A part of the account page. Empty if the app has no tokens.
    pub(super) fn token_list(&self, users: &Users, user: &User) -> Result<String> {
        if !self.auth().tokens {
            return Ok(String::new());
        }
        let rows = users.tokens(&user.id, now())?.into_iter().map(|token| {
            let used = match token.used {
                Some(used) => format!("Last used {used}"),
                None => "Never used".into(),
            };
            format!(
                "<li><span>{}<br><small>{}<br>Ends {}. {used}</small></span> {}</li>\n",
                escape(&token.name),
                escape(&token.scopes.join(", ")),
                token.ends,
                button(
                    "end-token",
                    &BASE64_URL_SAFE_NO_PAD.encode(token.hash),
                    "End"
                ),
            )
        });
        let rows: String = rows.collect();
        Ok(format!(
            "<h2>API tokens</h2>
<p>With a token, a program can use the app for you.</p>
<ul>
{rows}</ul>
<p><a href=\"{NEW_TOKEN}\">Make a token</a></p>
"
        ))
    }

    pub(super) async fn token_page(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
        client: Client,
    ) -> Answer {
        if !self.auth().tokens {
            return Err(crate::http::not_found());
        }
        let user = self.user(&request.method, &request.headers)?;
        let session = session(&request.headers, &self.cookie_name());
        let Some((user, current)) = user.zip(session) else {
            return Ok(go_to(&format!("{SIGN_IN}?next={NEW_TOKEN}")));
        };
        // Whoever finds an open browser must not get something that lasts longer.
        let is_recent = users.is_newer(&current, now() - RECENT);
        let is_recent = is_recent.map_err(|e| failed(&e))?;
        let found = users.find_password(&user.email).map_err(|e| failed(&e))?;
        let has_password = found.is_some_and(|(_, password)| password.is_some());
        if !is_recent && !has_password {
            let text = format!(
                "<p>It has been a while since you signed in. <a href=\"{SIGN_IN}?next={NEW_TOKEN}\">Sign in again</a> to make a token.</p>"
            );
            return Ok(self.page(StatusCode::OK, "Make a token", &text));
        }
        let offered = offered(self.app(), &user.role);
        let show = |status, form: &Form, problem: Option<&str>| {
            let form = token_form(&offered, !is_recent, form, problem);
            self.page(status, "Make a token", &form)
        };
        match request.method {
            Method::GET | Method::HEAD => Ok(show(StatusCode::OK, &Form::parse(b""), None)),
            Method::POST => {
                let form = self.form(request, body).await?;
                let refuse = |status, problem: &str| Err(show(status, &form, Some(problem)));
                if !is_recent {
                    let password = form.get("password");
                    let checked = self.check_password(users, &user.email, password, client);
                    if let Err((status, problem)) = checked.await? {
                        return refuse(status, &problem);
                    }
                }
                let invalid = StatusCode::UNPROCESSABLE_ENTITY;
                let name = form.get("name").trim();
                let is_fine = !name.is_empty() && !name.contains(char::is_control);
                if !is_fine || name.chars().count() > LONGEST_NAME {
                    return refuse(invalid, "Give the token a name of at most 100 characters");
                }
                let is_asked = |name: &&str| form.all("scope").any(|asked| asked == *name);
                let scopes = offered.iter().map(|(name, _)| *name).filter(is_asked);
                let scopes: Vec<String> = scopes.map(String::from).collect();
                if scopes.is_empty() {
                    return refuse(invalid, "Choose what the token can do");
                }
                let days = form.get("days").parse::<i64>().ok();
                let days = days.filter(|days| TIMES.iter().any(|(time, _)| time == days));
                let Some(days) = days else {
                    return refuse(invalid, "Choose when the token ends");
                };
                let others = users.tokens(&user.id, now()).map_err(|e| failed(&e))?;
                if others.len() >= MOST {
                    return refuse(invalid, "You have 50 tokens already. End one first");
                }
                let (token, new) = self.new_token(name, scopes, days);
                let detail = Some(name.to_string());
                let audited = Change {
                    user: user.id.clone(),
                    action: "token.add",
                    detail,
                };
                let add = move |users: &Users| users.add_token(&new, &user.id, now());
                if !self.audited(users, audited, add, |added| *added).await? {
                    return Ok(go_to(SIGN_IN));
                }
                let text = format!(
                    "<p>Copy it now. It is not shown again.</p>
<p class=\"secret\"><code>{}</code></p>
<p>Programs send it with each request, as <code>Authorization: Bearer</code> and the token. Whoever has it can do what you allowed, so keep it like a password.</p>
<p><a href=\"{ACCOUNT}\">Back to your account</a></p>",
                    escape(&token)
                );
                Ok(self.page(StatusCode::OK, "Your new token", &text))
            }
            _ => Err(wrong_method("GET, HEAD, POST")),
        }
    }

    /// Asks a user who gets a new password what else should end, if anything.
    pub(super) fn ends_question(&self, users: &Users, id: &str) -> Result<String> {
        let mut question = match users.tokens(id, now())?.len() {
            0 => String::new(),
            count => format!(
                "<label class=\"choice\"><input type=\"checkbox\" name=\"tokens\" value=\"end\"> <span>Also end my API tokens ({count}). Do this if somebody else may have used your account.</span></label>\n"
            ),
        };
        let linked = users.identities(id)?;
        if !linked.is_empty() {
            let providers = self.auth().providers.label_list(&linked);
            question += &format!(
                "<label class=\"choice\"><input type=\"checkbox\" name=\"linked\" value=\"remove\"> <span>Also remove the accounts that I sign in with ({}). Do this if somebody else may have added one.</span></label>\n",
                escape(&providers)
            );
        }
        let agents = self.agent_count(users, id)?;
        if agents > 0 {
            question += &format!(
                "<label class=\"choice\"><input type=\"checkbox\" name=\"agents\" value=\"end\"> <span>Also disconnect my agents ({agents}). Do this if somebody else may have connected one.</span></label>\n"
            );
        }
        let passkeys = users.passkeys(id)?.len();
        if passkeys > 0 {
            question += &format!(
                "<label class=\"choice\"><input type=\"checkbox\" name=\"passkeys\" value=\"remove\"> <span>Also remove my passkeys ({passkeys}). Do this if somebody else may have added one.</span></label>\n"
            );
        }
        Ok(question)
    }
}

/// What the answer to [`Server::ends_question`] asks for.
pub fn ends(form: &Form) -> Ends {
    Ends {
        tokens: form.get("tokens") == "end",
        identities: form.get("linked") == "remove",
        passkeys: form.get("passkeys") == "remove",
        agents: form.get("agents") == "end",
    }
}

/// `last` is what was sent before, if something in it was wrong.
fn token_form(
    offered: &[(&str, &str)],
    asks_password: bool,
    last: &Form,
    problem: Option<&str>,
) -> String {
    if offered.is_empty() {
        return format!(
            "<p>There is nothing that a token could do for your account.</p>\n<p><a href=\"{ACCOUNT}\">Back to your account</a></p>"
        );
    }
    let scopes = offered.iter().map(|(name, description)| {
        let is_chosen = last.all("scope").any(|chosen| chosen == *name);
        let checked = if is_chosen { " checked" } else { "" };
        format!(
            "<label class=\"choice\"><input type=\"checkbox\" name=\"scope\" value=\"{name}\"{checked}> <span>{}<br><small>{name}</small></span></label>\n",
            escape(description)
        )
    });
    let scopes: String = scopes.collect();
    let chosen = last.get("days").parse().unwrap_or(USUAL);
    let times = TIMES.iter().map(|(days, text)| {
        let selected = if *days == chosen { " selected" } else { "" };
        format!("<option value=\"{days}\"{selected}>{text}</option>")
    });
    let times: String = times.collect();
    let password = match asks_password {
        true => password_field("Your password"),
        false => String::new(),
    };
    format!(
        "{}<form method=\"post\" action=\"{NEW_TOKEN}\">
<label for=\"name\">Name, such as the program that uses it</label>
<input id=\"name\" name=\"name\" maxlength=\"{LONGEST_NAME}\" value=\"{}\" required>
<fieldset>
<legend>What it can do</legend>
{scopes}</fieldset>
<label for=\"days\">Ends after</label>
<select id=\"days\" name=\"days\">{times}</select>
{password}<button>Make the token</button>
</form>
<p><a href=\"{ACCOUNT}\">Back to your account</a></p>",
        alert(problem),
        escape(last.get("name")),
    )
}

/// What a form on the account page names.
pub fn named(form: &Form) -> Option<Hash> {
    let given = BASE64_URL_SAFE_NO_PAD.decode(form.get("id")).ok()?;
    Hash::try_from(given).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bearer_tokens_are_ours() {
        let find = |values: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in values {
                headers.append(header::AUTHORIZATION, value.parse().unwrap());
            }
            bearer(&headers).map(String::from)
        };
        assert_eq!(find(&["Bearer a_b"]).as_deref(), Some("a_b"));
        assert_eq!(find(&["bearer  a"]).as_deref(), Some("a"));
        assert_eq!(find(&["Basic x", "Bearer a"]).as_deref(), Some("a"));
        assert_eq!(find(&["Bearer "]), None);
        for other in [&[][..], &["Basic a"], &["Bearera"]] {
            assert_eq!(find(other), None);
        }
    }
}
