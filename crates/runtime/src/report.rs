//! What the server recorded, as JSON, for the operator's commands and the
//! dashboard: requests and lines, sums per endpoint, and the audit trail.

use std::collections::HashMap;
use std::time::SystemTime;

use app_data::audit::{Actor, Entry};
use app_data::telemetry::{Kind, Line, Request, Summary, Way, time_of};
use app_data::{ADMINS, Folder, SYSTEM, Users};
use serde_json::{Value, json};

use crate::log::{Level, timestamp};
use crate::request::RequestId;

/// Milliseconds since 1970.
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.unwrap_or_default().as_millis() as i64
}

/// Such as 30m, in milliseconds.
pub fn duration(text: &str) -> Option<i64> {
    let text = text.trim();
    let unit = match text.chars().last()? {
        's' => 1000,
        'm' => 60_000,
        'h' => 3_600_000,
        'd' => 86_400_000,
        _ => return None,
    };
    let number: i64 = text[..text.len() - 1].parse().ok().filter(|n| *n > 0)?;
    number.checked_mul(unit)
}

pub fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Endpoint => "endpoint",
        Kind::File => "file",
        Kind::Page => "page",
    }
}

pub fn way_name(request: &Request) -> Option<&'static str> {
    request.way.map(|way| match way {
        Way::Browser => "browser",
        Way::Token => "token",
        Way::Admin => "admin",
        Way::Agent => "agent",
    })
}

pub fn line_json(line: &Line) -> Value {
    let mut value = json!({
        "time": timestamp(time_of(line.id) as u64),
        "level": Level::from_number(line.level).name(),
    });
    if let Some(request) = line.request {
        value["request"] = RequestId::from_number(request as u64).to_string().into();
    }
    if let Some(endpoint) = &line.endpoint {
        value["endpoint"] = endpoint.as_str().into();
    }
    value["message"] = line.message.as_str().into();
    value
}

/// A request, if it was recorded, and its lines.
pub fn recorded_json(id: i64, request: Option<&Request>, lines: &[Line]) -> Value {
    let mut value = json!({
        "request": RequestId::from_number(id as u64).to_string(),
        "time": timestamp(time_of(id) as u64),
    });
    if let Some(request) = request {
        let fields = json!({
            "kind": kind_name(request.kind),
            "name": request.name,
            "method": request.method,
            "status": request.status,
            "error": request.error,
            "tookMs": request.took_us as f64 / 1000.0,
            "waitedMs": request.queued_us.map(|micros| micros as f64 / 1000.0),
            "writingMs": request.writing_us.map(|micros| micros as f64 / 1000.0),
            "memoryBytes": request.memory,
            "bytesIn": request.bytes_in,
            "bytesOut": request.bytes_out,
            "user": request.user,
            "way": way_name(request),
            "proxyId": request.proxy_id,
            "grant": request.grant,
        });
        for (name, field) in fields.as_object().expect("is an object") {
            if !field.is_null() {
                value[name] = field.clone();
            }
        }
    }
    let lines: Vec<Value> = lines.iter().map(line_json).collect();
    value["lines"] = lines.into();
    value
}

pub fn summary_json(kind: Kind, found: &str, summary: &Summary) -> Value {
    let milliseconds = |share| summary.took.percentile(share).map(|micros| micros / 1000.0);
    let calls = summary.calls.max(1) as f64;
    json!({
        "kind": kind_name(kind),
        "name": found,
        "calls": summary.calls,
        "errors": summary.errors,
        "refused": summary.refused,
        "limits": summary.limited,
        "p50Ms": milliseconds(0.5),
        "p95Ms": milliseconds(0.95),
        "p99Ms": milliseconds(0.99),
        "waitedMs": summary.queued_us as f64 / calls / 1000.0,
        "writingMs": summary.writing_us as f64 / calls / 1000.0,
        "memoryBytes": summary.memory,
    })
}

/// Who the IDs in the audit trail are, as far as we still know.
pub struct Names {
    users: Option<Users>,
    /// By ID.
    admins: HashMap<String, String>,
}

impl Names {
    /// Makes no file.
    pub fn of(data: &Folder) -> Self {
        let users = match data.has(SYSTEM) {
            true => data.users().ok(),
            false => None,
        };
        let admins = match data.has(ADMINS) {
            true => data
                .admins()
                .and_then(|admins| admins.list())
                .unwrap_or_default(),
            false => Vec::new(),
        };
        let admins = admins.into_iter().map(|one| (one.admin.id, one.admin.name));
        Self {
            users,
            admins: admins.collect(),
        }
    }

    /// What entries about `who` name: a user by address or ID, an invited one by
    /// the hash of the address, or an admin by name.
    pub fn about(&self, who: &str) -> crate::Result<Vec<String>> {
        let mut about = Vec::new();
        let found = self
            .users
            .as_ref()
            .map(|users| users.find(who))
            .transpose()?;
        about.extend(found.flatten().map(|user| user.id));
        about.push(crate::auth::email_subject(who));
        about.push(who.to_string());
        let admin = self.admins.iter().find(|(_, name)| *name == who);
        about.extend(admin.map(|(id, _)| id.clone()));
        about.push(format!("admin {who}"));
        Ok(about)
    }

    /// The IDs of the people whose address or name has `part` in it.
    pub fn named(&self, part: &str) -> Vec<String> {
        let part = part.to_lowercase();
        let mut found = Vec::new();
        if let Some(users) = &self.users {
            let all = users.list(crate::auth::now()).unwrap_or_default();
            for one in all.iter().filter(|one| one.email.contains(&part)) {
                if let Ok(Some(user)) = users.find(&one.email) {
                    found.push(user.id);
                }
                // As those are named who were invited and have no account yet.
                found.push(crate::auth::email_subject(&one.email));
            }
        }
        let admins = self.admins.iter();
        let admins = admins.filter(|(_, name)| name.to_lowercase().contains(&part));
        found.extend(admins.map(|(id, _)| id.clone()));
        found
    }

    /// An address if the user still has an account, or else the ID.
    pub fn person(&self, id: &str) -> String {
        let found = self
            .users
            .as_ref()
            .and_then(|users| users.find_by_id(id).ok().flatten());
        found.map_or_else(|| id.to_string(), |user| user.email)
    }

    pub fn actor(&self, entry: &Entry) -> String {
        match &entry.actor {
            Actor::Operator(name) => format!("operator {name}"),
            Actor::User(id) => self.person(id),
            Actor::Admin(id) => format!("admin {}", self.admins.get(id).unwrap_or(id)),
        }
    }

    /// Users by their address, and anything else as it is.
    pub fn subject(&self, entry: &Entry) -> Option<String> {
        let subject = entry.subject.as_deref()?;
        let is_user = entry.action.starts_with("users.")
            || matches!(entry.actor, Actor::User(_) | Actor::Admin(_));
        Some(match is_user {
            true => self.person(subject),
            false => subject.to_string(),
        })
    }
}

pub fn outcome(entry: &Entry) -> &'static str {
    match entry.done {
        Some(true) => "done",
        Some(false) => "failed",
        None => "cut off",
    }
}

pub fn entry_json(entry: &Entry, names: &Names) -> Value {
    let (kind, who) = match &entry.actor {
        Actor::Operator(name) => ("operator", name.clone()),
        Actor::User(id) => ("user", id.clone()),
        Actor::Admin(id) => ("admin", id.clone()),
    };
    let mut value = json!({
        "time": timestamp(entry.time() as u64),
        "actor": { "kind": kind, "id": who, "shown": names.actor(entry) },
        "action": entry.action,
        "outcome": outcome(entry),
    });
    if let Some(subject) = &entry.subject {
        value["subject"] = subject.as_str().into();
        value["subjectShown"] = names.subject(entry).into();
    }
    if let Some(detail) = &entry.detail {
        value["detail"] = detail.as_str().into();
    }
    if let Some(request) = entry.request {
        value["request"] = RequestId::from_number(request as u64).to_string().into();
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_have_a_unit() {
        assert_eq!(duration("30m"), Some(1_800_000));
        assert_eq!(duration(" 7d "), Some(604_800_000));
        assert_eq!(duration("45s"), Some(45_000));
        for wrong in [
            "",
            "m",
            "30",
            "-1h",
            "0h",
            "1.5h",
            "1w",
            "99999999999999999d",
        ] {
            assert_eq!(duration(wrong), None, "{wrong}");
        }
    }
}
