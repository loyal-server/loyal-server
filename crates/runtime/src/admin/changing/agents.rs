//! The agents that users connected, and what operators turn off for them. The
//! switches are in `admin.db`, so that a restore cannot turn agents on again.

use std::collections::BTreeSet;

use app_data::SYSTEM;
use app_data::admins::Switch;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Doing, Done, failed, invalid, missing, read, refused};
use crate::auth::agents::host;

/// How far back activity counts.
const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Switched {
    /// app, role or tool.
    kind: String,
    #[serde(default)]
    name: String,
    on: bool,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    grant: String,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

/// The tools of the app: its exposed endpoints, with their scopes.
fn tools(doing: &Doing) -> Vec<(String, String, bool)> {
    let app = doing.running.endpoints.app();
    let exposed = app.endpoints.iter().filter_map(|endpoint| {
        let mcp = endpoint.mcp.as_ref()?;
        let scope = endpoint.scope.clone().unwrap_or_default();
        Some((endpoint.name.clone(), scope, mcp.read_only))
    });
    exposed.collect()
}

pub fn list(doing: &Doing) -> Done {
    let admins = doing.data.admins().map_err(|problem| failed(&problem))?;
    let off = admins.agents_off().map_err(|problem| failed(&problem))?;
    let tools = tools(doing);
    // Also what this version no longer has, so that it can be turned on again.
    let names = |known: &mut dyn Iterator<Item = String>, off: &BTreeSet<String>| {
        let known: Vec<String> = known.collect();
        let mut all: Vec<Value> = known
            .iter()
            .map(|name| json!({ "name": name, "on": !off.contains(name), "known": true }))
            .collect();
        let gone = off.iter().filter(|name| !known.contains(name));
        all.extend(gone.map(|name| json!({ "name": name, "on": false, "known": false })));
        all
    };
    let roles = names(&mut doing.running.roles.iter().cloned(), &off.roles);
    let mut tool_names = tools.iter().map(|(name, ..)| name.clone());
    let mut switched_tools = names(&mut tool_names, &off.tools);
    for (tool, (_, scope, read_only)) in switched_tools.iter_mut().zip(&tools) {
        tool["scope"] = json!(scope);
        tool["readOnly"] = json!(read_only);
    }
    let grants = match doing.data.has(SYSTEM) {
        true => grants(doing)?,
        false => Vec::new(),
    };
    Ok(json!({
        "app": !off.app,
        "roles": roles,
        "tools": switched_tools,
        "grants": grants,
    }))
}

fn grants(doing: &Doing) -> Result<Vec<Value>, axum::http::Response<axum::body::Body>> {
    let users = doing.data.users().map_err(|problem| failed(&problem))?;
    let every = users
        .every_connection(crate::auth::now())
        .map_err(|problem| failed(&problem))?;
    let reader = doing.data.telemetry_reader().ok().flatten();
    let since = crate::auth::now() * 1000 - WEEK_MS;
    let all = every.iter().map(|one| {
        let agent = &one.agent;
        let activity = reader
            .as_ref()
            .and_then(|reader| reader.grant_activity(&agent.id, since).ok());
        let (calls, failed) = activity.unwrap_or_default();
        json!({
            "id": agent.id,
            "email": one.email,
            "role": one.role,
            "name": agent.name,
            "from": host(&agent.client),
            "client": agent.client,
            "scopes": agent.scopes,
            "created": agent.created,
            "ends": agent.ends,
            "used": agent.used,
            "calls": calls,
            "failed": failed,
        })
    });
    Ok(all.collect())
}

pub fn switch(doing: &Doing, body: &[u8]) -> Done {
    let Switched { kind, name, on, .. } = read(body)?;
    let (switch, subject) = match kind.as_str() {
        "app" => (Switch::App, "app".to_string()),
        "role" => (Switch::Role(name.clone()), format!("role {name}")),
        "tool" => (Switch::Tool(name.clone()), format!("tool {name}")),
        _ => return Err(invalid("Choose app, role or tool")),
    };
    // What is gone can only be turned on again.
    let is_known = match &switch {
        Switch::App => true,
        Switch::Role(name) => doing.running.roles.contains(name),
        Switch::Tool(name) => tools(doing).iter().any(|(tool, ..)| tool == name),
    };
    if !on && !is_known {
        return Err(refused(format!("The app has no {subject}")));
    }
    let admins = doing.data.admins().map_err(|problem| failed(&problem))?;
    let state = if on { "on" } else { "off" };
    let entry = doing.entry("agents.switch", subject.clone(), Some(state.into()));
    let changed = doing.record(entry, || admins.set_agents(&switch, on), |_| true)?;
    let what = match &switch {
        Switch::App => "Agent access".to_string(),
        Switch::Role(name) => format!("Agent access for the role {name}"),
        Switch::Tool(name) => format!("The tool {name}"),
    };
    let done = match changed {
        true => format!("{what} is {state}"),
        false => format!("{what} was {state} already"),
    };
    Ok(json!({ "done": done }))
}

pub fn disconnect(doing: &Doing, body: &[u8]) -> Done {
    let Grant { grant, .. } = read(body)?;
    let users = doing.data.users().map_err(|problem| failed(&problem))?;
    let every = users
        .every_connection(crate::auth::now())
        .map_err(|problem| failed(&problem))?;
    let Some(found) = every.iter().find(|one| one.agent.id == grant) else {
        return Err(missing("such agent. Its user may have disconnected it"));
    };
    let user = users
        .find(&found.email)
        .map_err(|problem| failed(&problem))?;
    let subject = user.map_or_else(|| found.email.clone(), |user| user.id);
    let from = host(&found.agent.client);
    let entry = doing.entry("agents.disconnect", subject, Some(from.clone()));
    let ended = doing.record(entry, || users.end_grant(&grant), Option::is_some)?;
    match ended {
        Some(_) => Ok(json!({
            "done": format!("Disconnected {} from {from} of {}", found.agent.name, found.email)
        })),
        None => Err(missing("such agent. Its user may have disconnected it")),
    }
}
