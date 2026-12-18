//! Who changed what: the operator with commands, and users their own accounts.
//! In a file of its own, since a restore puts back an older `system.db`, which
//! would erase what happened since, the restore included.
//!
//! An entry is stored before its action happens, and marked done or failed
//! afterwards. If it cannot be stored, the action does not happen. An entry that
//! is neither was cut off, such as by a power cut.

use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, now, text};

/// Bits below the time in milliseconds, as in telemetry.
const TIME_SHIFT: u32 = 20;
const STEPS: [&str; 1] = ["
    -- actor: 0 for the operator, with the name of the system user, 1 for a user
    -- and 2 for an admin, with their ID. subject is the ID of the user that the
    -- action was about, or the name of what it changed. done is 1 or 0 once the
    -- action is over.
    CREATE TABLE entries (
        id INTEGER PRIMARY KEY,
        actor_kind INTEGER NOT NULL,
        actor TEXT NOT NULL,
        action TEXT NOT NULL,
        subject TEXT,
        detail TEXT,
        request INTEGER,
        done INTEGER
    ) STRICT;
    CREATE INDEX entries_by_actor ON entries (actor, id);
    CREATE INDEX entries_by_subject ON entries (subject, id) WHERE subject IS NOT NULL;"];
const VERSION: i64 = STEPS.len() as i64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Actor {
    /// With the name of the system user who ran the command.
    Operator(String),
    /// With the user's ID.
    User(String),
    Admin(String),
}

impl Actor {
    fn parts(&self) -> (i64, &str) {
        match self {
            Actor::Operator(name) => (0, name),
            Actor::User(id) => (1, id),
            Actor::Admin(id) => (2, id),
        }
    }

    fn from_parts(kind: i64, name: String) -> Self {
        match kind {
            0 => Actor::Operator(name),
            1 => Actor::User(name),
            _ => Actor::Admin(name),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewEntry {
    pub actor: Actor,
    /// Such as "users.role" or "password.change".
    pub action: &'static str,
    pub subject: Option<String>,
    /// Never secrets or email addresses.
    pub detail: Option<String>,
    /// The ID of the request that asked for it.
    pub request: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i64,
    pub actor: Actor,
    pub action: String,
    pub subject: Option<String>,
    pub detail: Option<String>,
    pub request: Option<i64>,
    /// `None` if it was cut off.
    pub done: Option<bool>,
}

impl Entry {
    /// In milliseconds since 1970.
    pub fn time(&self) -> i64 {
        self.id >> TIME_SHIFT
    }
}

/// Several processes can write at once: the server, and the operator's commands.
pub struct Audit {
    connection: Mutex<Connection>,
}

/// What to show.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub since_ms: Option<i64>,
    /// As actor or subject.
    pub about: Vec<String>,
    pub limit: usize,
}

pub(crate) fn prepare(connection: &Connection) -> Result<()> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(text)?;
    if !(0..=VERSION).contains(&version) {
        return Err("it is from a newer version of the server. Start that one".into());
    }
    for (done, step) in STEPS.iter().enumerate().skip(version as usize) {
        let next = done + 1;
        // Another process may do the same at the same time.
        let step = format!("BEGIN IMMEDIATE; {step} PRAGMA user_version = {next}; COMMIT;");
        if let Err(error) = connection.execute_batch(&step) {
            let _ = connection.execute_batch("ROLLBACK");
            let now: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(text)?;
            if now <= done as i64 {
                return Err(text(error));
            }
        }
    }
    Ok(())
}

fn entry(row: &rusqlite::Row) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        actor: Actor::from_parts(row.get(1)?, row.get(2)?),
        action: row.get(3)?,
        subject: row.get(4)?,
        detail: row.get(5)?,
        request: row.get(6)?,
        done: row.get::<_, Option<bool>>(7)?,
    })
}

impl Audit {
    pub(crate) fn new(connection: Connection) -> Result<Self> {
        prepare(&connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    /// Stores `entry`, then does `action`, and notes how it ended. Does nothing if
    /// the entry cannot be stored.
    pub fn record<T>(&self, entry: &NewEntry, action: impl FnOnce() -> Result<T>) -> Result<T> {
        self.record_when(entry, action, |_| true)
    }

    /// Like `record`, for an action that can also end without changing anything.
    /// `changed` says whether its result means that it did.
    pub fn record_when<T>(
        &self,
        entry: &NewEntry,
        action: impl FnOnce() -> Result<T>,
        changed: impl FnOnce(&T) -> bool,
    ) -> Result<T> {
        let id = self.begin(entry, now())?;
        let result = action();
        // The action happened, and the entry says that it began.
        let _ = self.end(id, result.as_ref().is_ok_and(changed));
        result
    }

    /// Returns the entry's ID.
    pub fn begin(&self, entry: &NewEntry, at_ms: i64) -> Result<i64> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let (kind, actor) = entry.actor.parts();
        let problem = |error| format!("the audit trail cannot be written: {}", text(error));
        let insert = "INSERT INTO entries (id, actor_kind, actor, action, subject, detail, request)
            VALUES ((SELECT max(?1, coalesce(max(id), 0) + 1) FROM entries), ?2, ?3, ?4, ?5, ?6, ?7)
            RETURNING id";
        connection
            .query_row(
                insert,
                params![
                    at_ms << TIME_SHIFT,
                    kind,
                    actor,
                    entry.action,
                    entry.subject,
                    entry.detail,
                    entry.request
                ],
                |row| row.get(0),
            )
            .map_err(problem)
    }

    pub fn end(&self, id: i64, done: bool) -> Result<()> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let update = "UPDATE entries SET done = ?2 WHERE id = ?1";
        connection
            .execute(update, params![id, done])
            .map(drop)
            .map_err(text)
    }

    /// Like `end`, and also names the subject, which was not known before.
    pub fn end_about(&self, id: i64, done: bool, subject: &str) -> Result<()> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let update = "UPDATE entries SET done = ?2, subject = ?3 WHERE id = ?1";
        connection
            .execute(update, params![id, done, subject])
            .map(drop)
            .map_err(text)
    }

    /// Deletes entries from before `oldest_ms`, and returns how many.
    pub fn trim(&self, oldest_ms: i64) -> Result<usize> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let delete = "DELETE FROM entries WHERE id < ?1";
        connection
            .execute(delete, [oldest_ms << TIME_SHIFT])
            .map_err(text)
    }

    /// The last of what `filter` asks for, oldest first.
    pub fn entries(&self, filter: &Filter) -> Result<Vec<Entry>> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let since = filter.since_ms.map_or(0, |ms| ms << TIME_SHIFT);
        let about = serde_json::to_string(&filter.about).map_err(|error| error.to_string())?;
        let query = "SELECT id, actor_kind, actor, action, subject, detail, request, done
            FROM entries WHERE id >= ?1 AND (?2 = '[]'
                OR (actor_kind != 0 AND actor IN (SELECT value FROM json_each(?2)))
                OR subject IN (SELECT value FROM json_each(?2)))
            ORDER BY id DESC LIMIT ?3";
        let mut statement = connection.prepare(query).map_err(text)?;
        let rows = statement
            .query_map(params![since, about, filter.limit as i64], entry)
            .map_err(text)?;
        let mut found: Vec<Entry> = rows.collect::<rusqlite::Result<_>>().map_err(text)?;
        found.reverse();
        Ok(found)
    }

    /// One entry, for tests and for checking what was written.
    pub fn find(&self, id: i64) -> Result<Option<Entry>> {
        let connection = self.connection.lock().expect("nothing panics with it");
        let query = "SELECT id, actor_kind, actor, action, subject, detail, request, done
            FROM entries WHERE id = ?1";
        connection
            .query_row(query, [id], entry)
            .optional()
            .map_err(text)
    }
}

/// The system user who runs this process, such as "rob (uid 501)". The name is
/// what the environment says.
pub fn operator() -> String {
    let uid = rustix::process::getuid().as_raw();
    let name = ["USER", "LOGNAME"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|name| !name.is_empty()));
    match name {
        Some(name) => format!("{name} (uid {uid})"),
        None => format!("uid {uid}"),
    }
}

#[cfg(test)]
mod tests;
