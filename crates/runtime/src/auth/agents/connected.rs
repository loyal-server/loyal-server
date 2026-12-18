//! The Connected agents page, where users see and change what their agents can do.

use std::sync::Arc;

use app_data::telemetry::time_of;
use app_data::{Folder, User, Users};
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};

use super::super::pages::{Form, escape};
use super::super::{AGENTS, Answer, Change, SIGN_IN, failed, go_to, now};
use super::agent_scopes;
use super::clients::host;
use crate::http::{Server, not_found, wrong_method};
use crate::log::{log_warn, timestamp};

/// Calls shown for each agent.
const MOST_CALLS: usize = 20;
const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// A form with nothing but a button. The values can be used in HTML.
fn button(fields: &[(&str, &str)], label: &str) -> String {
    let fields: String = (fields.iter())
        .map(|(name, value)| format!("<input type=\"hidden\" name=\"{name}\" value=\"{value}\">"))
        .collect();
    format!("<form method=\"post\" action=\"{AGENTS}\">{fields}<button>{label}</button></form>")
}

impl Server {
    pub(in super::super) async fn agents_page(
        &self,
        users: &Arc<Users>,
        request: &Parts,
        body: Body,
    ) -> Answer {
        if !self.has_agents() {
            return Err(not_found());
        }
        let Some(user) = self.user(&request.method, &request.headers)? else {
            return Ok(go_to(&format!("{SIGN_IN}?next={AGENTS}")));
        };
        match request.method {
            Method::GET | Method::HEAD => {
                let note = match request.uri.query() {
                    Some("removed") => {
                        "<p role=\"status\">The agent cannot do that any more.</p>\n"
                    }
                    Some("disconnected") => "<p role=\"status\">The agent is disconnected.</p>\n",
                    _ => "",
                };
                self.agents_list(users, &user, request, note)
            }
            Method::POST => {
                let form = self.form(request, body).await?;
                self.change_agent(users, user, form).await
            }
            _ => Err(wrong_method("GET, HEAD, POST")),
        }
    }

    async fn change_agent(&self, users: &Arc<Users>, user: User, form: Form) -> Answer {
        let grant = form.get("id").to_string();
        let found = users.connections(&user.id, now()).map_err(|e| failed(&e))?;
        let Some(agent) = found.into_iter().find(|agent| agent.id == grant) else {
            return Ok(go_to(AGENTS));
        };
        let from = host(&agent.client);
        match form.get("action") {
            "remove" => {
                let scope = form.get("scope").to_string();
                let left: Vec<&String> = agent.scopes.iter().filter(|one| **one != scope).collect();
                let left: Vec<&str> = left.into_iter().map(String::as_str).collect();
                let change = Change {
                    user: user.id.clone(),
                    action: match left.is_empty() {
                        true => "agent.disconnect",
                        false => "agent.change",
                    },
                    detail: Some(format!("{from} {}", left.join(" ")).trim_end().to_string()),
                };
                let id = user.id.clone();
                let remove = move |users: &Users| users.remove_scope(&id, &grant, &scope);
                self.audited(users, change, remove, Option::is_some).await?;
                Ok(go_to(&format!("{AGENTS}?removed")))
            }
            "disconnect" => {
                let change = Change {
                    user: user.id.clone(),
                    action: "agent.disconnect",
                    detail: Some(from),
                };
                let id = user.id.clone();
                let end = move |users: &Users| users.disconnect(&id, &grant);
                self.audited(users, change, end, Option::is_some).await?;
                Ok(go_to(&format!("{AGENTS}?disconnected")))
            }
            _ => Ok(go_to(AGENTS)),
        }
    }

    /// `note` is HTML.
    fn agents_list(&self, users: &Users, user: &User, request: &Parts, note: &str) -> Answer {
        let app = self.app();
        let agents = users.connections(&user.id, now()).map_err(|e| failed(&e))?;
        let possible = agent_scopes(app, Some(&user.role));
        let reader = self.auth().data.as_ref().and_then(|data| {
            data.telemetry_reader().unwrap_or_else(|problem| {
                log_warn!("agents' calls cannot be read: {problem}");
                None
            })
        });
        let since = app_data::now() - WEEK_MS;
        let mut list = String::new();
        for agent in &agents {
            let id = escape(&agent.id);
            let scopes: String = (agent.scopes.iter())
                .map(|scope| {
                    let is_possible = possible.iter().any(|(name, _)| *name == scope);
                    let described = app
                        .scopes
                        .get(scope)
                        .map_or(scope.as_str(), |one| &one.description);
                    let note = match is_possible {
                        true => String::new(),
                        false => "<br><small>Your account cannot do this now.</small>".into(),
                    };
                    let scope = escape(scope);
                    let remove = button(
                        &[("action", "remove"), ("id", &id), ("scope", &scope)],
                        "Remove",
                    );
                    format!(
                        "<li><span>{}{note}</span> {remove}</li>\n",
                        escape(described)
                    )
                })
                .collect();
            let calls = match &reader {
                Some(reader) => reader
                    .of_grant(&agent.id, since, MOST_CALLS)
                    .unwrap_or_else(|problem| {
                        log_warn!("agents' calls cannot be read: {problem}");
                        Vec::new()
                    }),
                None => Vec::new(),
            };
            let calls: String = (calls.iter())
                .map(|call| {
                    let endpoint = app.endpoints.iter().find(|one| one.name == call.name);
                    let what = endpoint
                        .and_then(|one| one.description.as_deref())
                        .unwrap_or(&call.name);
                    let outcome = match &call.error {
                        None if call.status < 400 => "Done".to_string(),
                        None => format!("Not done ({})", call.status),
                        Some(code) => format!("Not done ({})", escape(code)),
                    };
                    let time = timestamp(time_of(call.id) as u64);
                    let time = format!("{} {} UTC", &time[..10], &time[11..16]);
                    format!(
                        "<li>{time}: {} <small>{outcome}</small></li>\n",
                        escape(what)
                    )
                })
                .collect();
            let calls = match calls.is_empty() {
                true => "<p>Nothing in the past week.</p>\n".to_string(),
                false => format!("<ul>\n{calls}</ul>\n"),
            };
            let used = match &agent.used {
                Some(used) => format!("Last used {used}"),
                None => "Not used yet".into(),
            };
            list += &format!(
                "<section>
<h2>{}</h2>
<p>From <strong>{}</strong>. Connected {}. {used}. Access ends {}.</p>
<h3>What it can do</h3>
<ul>
{scopes}</ul>
<h3>What it did</h3>
{calls}{}
</section>
",
                escape(&agent.name),
                escape(&host(&agent.client)),
                agent.created,
                agent.ends,
                button(&[("action", "disconnect"), ("id", &id)], "Disconnect"),
            );
        }
        if agents.is_empty() {
            list = "<p>No agent is connected.</p>\n".into();
        }
        // Grants stay while the operator has agents off, so say why they do nothing.
        let off = self.auth().agents_off();
        let stopped = match () {
            _ if agents.is_empty() => String::new(),
            _ if off.app || off.roles.contains(&user.role) => {
                "<p role=\"status\"><strong>The app's operators have turned off agents for now.</strong> \
                 Your agents stay connected, but can do nothing until agents are on again.</p>\n"
                    .to_string()
            }
            _ => {
                let tools: Vec<String> = (app.endpoints.iter())
                    .filter(|endpoint| endpoint.mcp.is_some() && off.tools.contains(&endpoint.name))
                    .map(|endpoint| {
                        let what = endpoint.description.as_deref().unwrap_or(&endpoint.name);
                        format!("<li>{}</li>", escape(what))
                    })
                    .collect();
                match tools.is_empty() {
                    true => String::new(),
                    false => format!(
                        "<p role=\"status\">The app's operators have turned off these for agents for now:</p>\n<ul>{}</ul>\n",
                        tools.join("")
                    ),
                }
            }
        };
        let address = format!("{}{}", self.base(request), super::MCP);
        let body = format!(
            "{note}{stopped}<p>To connect an agent, give it this address: <code>{}</code></p>
{list}<p><a href=\"{}\">Back to your account</a></p>",
            escape(&address),
            super::super::ACCOUNT,
        );
        Ok(self.page(StatusCode::OK, "Connected agents", &body))
    }

    /// For the question of what else a new password ends.
    pub(in super::super) fn agent_count(&self, users: &Users, id: &str) -> crate::Result<usize> {
        match self.has_agents() {
            true => Ok(users.connections(id, now())?.len()),
            false => Ok(0),
        }
    }
}

/// Only for reading telemetry, with the same path.
pub fn reading(data: &Folder) -> Folder {
    Folder::new(data.path())
}
