//! `my-app audit`: who changed what. Works while the app runs.

use app_data::audit::{Actor, Entry, Filter};
use app_data::{AUDIT, Folder};
use clap::Args;
use runtime::report::{Names, duration, entry_json, now, outcome};
use runtime::{Result, timestamp};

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
    let names = Names::of(data);
    let about = match &asked.user {
        Some(user) => names.about(user)?,
        None => Vec::new(),
    };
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
            true => println!("{}", entry_json(entry, &names)),
            false => println!("{}", entry_text(entry, &names)),
        }
    }
    Ok(())
}

fn entry_text(entry: &Entry, names: &Names) -> String {
    let mut text = format!(
        "{}  {}  {}",
        timestamp(entry.time() as u64),
        names.actor(entry),
        entry.action
    );
    let subject = names.subject(entry);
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
