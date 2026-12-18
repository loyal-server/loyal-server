//! Tokens of the admin MCP, which owners make for their agents. Each reads as a
//! viewer, and ends with its admin.

use serde::Deserialize;
use serde_json::json;

use super::{Doing, Done, failed, invalid, missing, read, refused};

const DAY: i64 = 24 * 60 * 60;
/// What a token can last, in days.
const DAYS: [i64; 4] = [7, 30, 90, 365];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Make {
    name: String,
    #[serde(default = "usual")]
    days: i64,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

fn usual() -> i64 {
    90
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    id: String,
    /// Checked before, in production.
    #[serde(default, rename = "confirm")]
    _confirm: bool,
}

pub fn list(doing: &Doing) -> Done {
    let admins = doing.data.admins().map_err(|problem| failed(&problem))?;
    let tokens = admins
        .tokens(crate::auth::now())
        .map_err(|problem| failed(&problem))?;
    let all: Vec<_> = tokens
        .iter()
        .map(|token| {
            json!({
                "id": token.id,
                "name": token.name,
                "admin": token.admin,
                "createdMs": token.created * 1000,
                "endsMs": token.ends * 1000,
                "usedMs": token.used.map(|used| used * 1000),
            })
        })
        .collect();
    Ok(json!({ "tokens": all, "days": DAYS }))
}

pub fn make(doing: &Doing, body: &[u8]) -> Done {
    let Make { name, days, .. } = read(body)?;
    if !DAYS.contains(&days) {
        return Err(invalid("Choose 7, 30, 90 or 365 days"));
    }
    let admins = doing.data.admins().map_err(|problem| failed(&problem))?;
    let (secret, id, now) = (
        crate::auth::secret(),
        crate::auth::new_id(),
        crate::auth::now(),
    );
    let name = name.trim().to_string();
    let entry = doing.entry(
        "admin.token",
        format!("token {name}"),
        Some(format!("{days} days")),
    );
    let hash = crate::auth::hash(&secret);
    let ends = now + days * DAY;
    let made = || admins.make_token(&doing.admin.id, &id, &name, &hash, ends, now);
    let made = doing.record(entry, made, Option::is_some)?;
    match made {
        Some(()) => Ok(json!({ "token": secret, "id": id, "endsMs": ends * 1000 })),
        None => Err(refused(format!(
            "Admins of a running server make tokens, at most {} each. End one first",
            app_data::admins::MOST_TOKENS
        ))),
    }
}

pub fn end(doing: &Doing, body: &[u8]) -> Done {
    let End { id, .. } = read(body)?;
    let admins = doing.data.admins().map_err(|problem| failed(&problem))?;
    let now = crate::auth::now();
    let found = admins.tokens(now).map_err(|problem| failed(&problem))?;
    let Some(token) = found.iter().find(|token| token.id == id) else {
        return Err(missing("such token. It may have ended already"));
    };
    let entry = doing.entry("admin.token-end", format!("token {}", token.name), None);
    let ended = doing.record(entry, || admins.end_token(&id), Option::is_some)?;
    match ended {
        Some(name) => Ok(json!({ "done": format!("Ended the token {name}") })),
        None => Err(missing("such token. It may have ended already")),
    }
}
