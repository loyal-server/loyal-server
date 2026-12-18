//! `my-app audit`: who changed what. Works while the app runs.

use app_data::audit::{Actor, Entry, Filter};
use app_data::{AUDIT, Folder, SYSTEM, Users};
use clap::Args;
use runtime::{Result, timestamp};
use serde_json::json;

use crate::logs::{duration, now};

pub const AUDIT_DAYS: &str = "AUDIT_DAYS";

#[derive(Args)]
pub struct Asked {
    /// Only what this user did, or what was done to them, by email address or ID
    #[arg(long, value_name = "USER")]
    user: Option<String>,
    /// Only what happened since then, such as 12h, 30d or 365d
    #[arg(long, value_name = "TIME")]
    since: Option<String>,
    /// How many entries at most
    #[arg(long, default_value_t = 50)]
    limit: usize,
    /// One JSON object per line, for programs
    #[arg(long)]
    json: bool,
}

/// From `AUDIT_DAYS`: 2 years if it is not set.
pub fn days(value: Option<&str>) -> Result<u32> {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => Ok(730),
        Some(value) => value
            .parse()
            .ok()
            .filter(|days| (1..=36_500).contains(days))
            .ok_or_else(|| format!("{AUDIT_DAYS} must be a number of days, 1 to 36500")),
    }
}

pub fn run(data: &Folder, asked: Asked) -> Result<()> {
    if !data.has(AUDIT) {
        println!("nothing was recorded yet");
        return Ok(());
    }
    let audit = data.audit()?;
    // Only to show addresses, so it must not make anything.
    let users = match data.has(SYSTEM) {
        true => data.users().ok(),
        false => None,
    };
    let mut about = Vec::new();
    if let Some(user) = &asked.user {
        let found = users
            .as_ref()
            .map(|users| users.find(user))
            .transpose()?
            .flatten();
        about.extend(found.map(|user| user.id));
        about.push(runtime::email_subject(user));
        about.push(user.clone());
    }
    let since_ms = match &asked.since {
        Some(text) => {
            Some(now() - duration(text).ok_or("--since takes a time such as 12h, 30d or 365d")?)
        }
        None => None,
    };
    let filter = Filter {
        since_ms,
        about,
        limit: asked.limit.max(1),
    };
    let entries = audit.entries(&filter)?;
    if entries.is_empty() && !asked.json {
        println!("nothing was recorded that matches");
    }
    for entry in &entries {
        match asked.json {
            true => println!("{}", entry_json(entry, users.as_ref())),
            false => println!("{}", entry_text(entry, users.as_ref())),
        }
    }
    Ok(())
}

/// An address if the user still has an account, or else the ID.
fn person(id: &str, users: Option<&Users>) -> String {
    let found = users.and_then(|users| users.find_by_id(id).ok().flatten());
    found.map_or_else(|| id.to_string(), |user| user.email)
}

fn actor(entry: &Entry, users: Option<&Users>) -> String {
    match &entry.actor {
        Actor::Operator(name) => format!("operator {name}"),
        Actor::User(id) => person(id, users),
        Actor::Admin(id) => format!("admin {}", person(id, users)),
    }
}

/// Users by their address, and anything else as it is.
fn subject(entry: &Entry, users: Option<&Users>) -> Option<String> {
    let subject = entry.subject.as_deref()?;
    let is_user = entry.action.starts_with("users.")
        || matches!(entry.actor, Actor::User(_) | Actor::Admin(_));
    Some(match is_user {
        true => person(subject, users),
        false => subject.to_string(),
    })
}

fn outcome(entry: &Entry) -> &'static str {
    match entry.done {
        Some(true) => "done",
        Some(false) => "failed",
        None => "cut off",
    }
}

fn entry_text(entry: &Entry, users: Option<&Users>) -> String {
    let mut text = format!(
        "{}  {}  {}",
        timestamp(entry.time() as u64),
        actor(entry, users),
        entry.action
    );
    let subject = subject(entry, users);
    // A user's own change is about them.
    let is_own = matches!(&entry.actor, Actor::User(id) if entry.subject.as_ref() == Some(id));
    if let Some(subject) = subject.filter(|_| !is_own) {
        text += &format!("  {subject}");
    }
    if let Some(detail) = &entry.detail {
        text += &format!("  ({detail})");
    }
    if entry.done != Some(true) {
        text += &format!("  {}", outcome(entry).to_uppercase());
    }
    text
}

fn entry_json(entry: &Entry, users: Option<&Users>) -> serde_json::Value {
    let (kind, who) = match &entry.actor {
        Actor::Operator(name) => ("operator", name.clone()),
        Actor::User(id) => ("user", id.clone()),
        Actor::Admin(id) => ("admin", id.clone()),
    };
    let mut value = json!({
        "time": timestamp(entry.time() as u64),
        "actor": { "kind": kind, "id": who, "shown": actor(entry, users) },
        "action": entry.action,
        "outcome": outcome(entry),
    });
    if let Some(subject) = &entry.subject {
        value["subject"] = subject.as_str().into();
    }
    if let Some(detail) = &entry.detail {
        value["detail"] = detail.as_str().into();
    }
    if let Some(request) = entry.request {
        value["request"] = runtime::RequestId::from_number(request as u64)
            .to_string()
            .into();
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_have_limits() {
        assert_eq!(days(None), Ok(730));
        assert_eq!(days(Some(" 30 ")), Ok(30));
        for wrong in ["0", "-1", "x", "36501"] {
            assert!(days(Some(wrong)).is_err(), "{wrong}");
        }
    }
}
