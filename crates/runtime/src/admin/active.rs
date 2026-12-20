//! Who is using the app: users whose sessions were used recently, and agents that
//! called. Not for the admin MCP, since names of browsers and agents are text that
//! others choose, which could instruct the operator's agent.

use app_data::{Folder, SYSTEM};
use serde_json::{Value, json};

use crate::Result;
use crate::report;

pub const PATH: &str = "/api/active";
/// Of each list, at most.
const MOST: usize = 20;
/// A session's use is written down only once an hour, so this includes everyone
/// of the last hour.
const USERS_SINCE: i64 = 2 * 60 * 60;
const AGENTS_SINCE: i64 = 60 * 60 * 1000;

pub fn read(data: &Folder) -> Result<Value> {
    // Without it, there are no users, and reading makes no file.
    if !data.has(SYSTEM) {
        return Ok(json!({ "users": null, "agents": null }));
    }
    let users = data.users()?;
    let now = crate::auth::now();
    let (total, sessions) = users.active_sessions(now - USERS_SINCE, now, MOST)?;
    let called = match data.telemetry_reader()? {
        Some(reader) => reader.grants_since(report::now() - AGENTS_SINCE)?,
        None => Vec::new(),
    };
    let mut agents = Vec::new();
    for (grant, last, calls) in called.iter().take(MOST) {
        // It may be disconnected by now.
        let (email, name) = users.grant_names(grant)?.unzip();
        agents.push(json!({ "name": name, "email": email, "calls": calls, "lastMs": last }));
    }
    Ok(json!({
        "users": { "total": total, "list": sessions },
        "agents": { "total": called.len(), "list": agents },
    }))
}
