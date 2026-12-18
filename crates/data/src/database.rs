//! Queries from endpoints. The text of a query comes from a worker, which can be
//! under an attacker's control, so SQLite is told for each what it may touch.
//!
//! Every connection belongs to a thread. Several only read, and one writes,
//! since SQLite allows one writer at a time.

mod connection;
mod queue;
mod reader;
mod rights;
mod rows;
#[cfg(test)]
mod tests;
mod writer;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rusqlite::ErrorCode;
use serde::Deserialize;
use tokio::sync::{Semaphore, oneshot};

use crate::{Result, text};
use connection::{Connection, Terms};
use queue::Queue;
use reader::{Read, Reading};
use rights::Allowed;
pub use rights::{Rights, Schema};
pub use writer::Transaction;
use writer::{Job, Task};

/// Numbers from here on are not exact in JavaScript.
const UNSAFE: u64 = 1 << 53;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub text: String,
    /// One for each `?`.
    pub values: Vec<Value>,
    pub want: Want,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Want {
    All,
    First,
    /// Only how many rows changed.
    Count,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "serde_json::Value")]
pub enum Value {
    Null,
    Whole(i64),
    Number(f64),
    Text(String),
    Bytes(Vec<u8>),
}

impl TryFrom<serde_json::Value> for Value {
    type Error = &'static str;

    /// Bytes have the form `{"base64":"..."}`. Not left to `serde`, which cannot try
    /// one type after another for numbers if some crate has turned on
    /// `arbitrary_precision`.
    fn try_from(value: serde_json::Value) -> std::result::Result<Self, Self::Error> {
        use serde_json::Value as Json;
        match value {
            Json::Null => Ok(Self::Null),
            Json::Number(number) => match number.as_i64() {
                Some(whole) if whole.unsigned_abs() < UNSAFE => Ok(Self::Whole(whole)),
                _ => number.as_f64().map(Self::Number).ok_or("not a number"),
            },
            Json::String(text) => Ok(Self::Text(text)),
            Json::Object(fields) if fields.len() == 1 => {
                let bytes = fields.get("base64").and_then(Json::as_str);
                let bytes = bytes.and_then(|bytes| BASE64_STANDARD.decode(bytes).ok());
                bytes.map(Self::Bytes).ok_or("not bytes")
            }
            _ => Err("not a value"),
        }
    }
}

/// Why a query failed. App code gets this.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    /// Which rule of a table was broken, or "other".
    pub code: &'static str,
    pub message: String,
    /// Not the fault of the query, so whoever runs the server should know.
    pub is_ours: bool,
}

impl Problem {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: "other",
            message: message.into(),
            is_ours: false,
        }
    }

    fn too_late() -> Self {
        Self::new("the database took longer than the call may")
    }
}

impl From<rusqlite::Error> for Problem {
    fn from(error: rusqlite::Error) -> Self {
        if let rusqlite::Error::MultipleStatement = error {
            return Self::new("use one query at a time, or db.batch");
        }
        if let rusqlite::Error::Empty = error {
            return Self::new("the query is empty");
        }
        let reason = error.sqlite_error().copied();
        let mut problem = Self::new(text(error));
        let Some(reason) = reason else {
            return problem;
        };
        problem.code = match reason.extended_code.get() {
            rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
            | rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY
            | rusqlite::ffi::SQLITE_CONSTRAINT_ROWID => "unique",
            rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY => "foreign_key",
            rusqlite::ffi::SQLITE_CONSTRAINT_NOTNULL => "not_null",
            rusqlite::ffi::SQLITE_CONSTRAINT_CHECK => "check",
            _ => "other",
        };
        problem.is_ours = matches!(
            reason.code,
            ErrorCode::DiskFull
                | ErrorCode::SystemIoFailure
                | ErrorCode::DatabaseCorrupt
                | ErrorCode::NotADatabase
                | ErrorCode::CannotOpen
                | ErrorCode::OutOfMemory
        );
        if reason.code == ErrorCode::OperationInterrupted {
            return Self::too_late();
        }
        problem
    }
}

/// An endpoint, as a user of the database.
struct User {
    allowed: Arc<Allowed>,
    /// Keeps its slow queries from taking every connection.
    turns: Semaphore,
}

type Answer<T> = std::result::Result<T, Problem>;

/// Cancels a job when its caller no longer waits.
struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub struct Database {
    readers: Arc<Queue<Read>>,
    writer: Arc<Queue<Job>>,
    /// One for each endpoint, `None` if it has no access. Then the admin
    /// dashboard's: one that reads every table, and one that writes them. Then the
    /// owner, if there is one.
    users: Vec<Option<User>>,
    /// How many endpoints there are.
    endpoints: usize,
}

/// The threads end when they have done what is left.
impl Drop for Database {
    fn drop(&mut self) {
        self.readers.close();
        self.writer.close();
    }
}

fn start_thread(work: impl FnOnce() + Send + 'static) -> Result<()> {
    let thread = std::thread::Builder::new().name("database".into());
    let started = thread.spawn(work);
    started.map_err(|error| format!("cannot start a thread: {error}"))?;
    Ok(())
}

fn gone<T>(_: T) -> Problem {
    Problem {
        is_ours: true,
        ..Problem::new("the database is closed")
    }
}

impl Database {
    /// The first connection is for writing. After `users`, there are the
    /// dashboard's two. With `has_owner`, there is one more user after all others,
    /// who may use every table.
    pub(crate) fn start(
        connections: Vec<rusqlite::Connection>,
        users: &[(&str, Option<&Rights>)],
        has_owner: bool,
    ) -> Result<Self> {
        let schema = Schema::read(&connections[0]).map_err(text)?;
        let (all, reads_all) = (schema.all(), schema.reads_all());
        let endpoints = users.len();
        let mut users = users.to_vec();
        // Without tables, nothing may be used.
        let any = |rights| (!all.write.is_empty()).then_some(rights);
        users.push(("the admin dashboard", any(&reads_all)));
        users.push(("the admin dashboard", any(&all)));
        if has_owner {
            users.push(("", Some(&all)));
        }
        let problems = users.iter().flat_map(|(name, rights)| {
            let missing = rights.map(|rights| schema.missing(rights));
            (missing.unwrap_or_default().into_iter())
                .map(move |missing| format!("{name}: {missing}"))
        });
        let problems: Vec<_> = problems.collect();
        if !problems.is_empty() {
            return Err(problems.join("\n"));
        }
        let half = ((connections.len() - 1) / 2).max(1);
        // The same rights have the same number, and so share prepared queries.
        let mut numbers = HashMap::new();
        let allowed = users.iter().map(|(_, rights)| {
            let allowed = schema.allowed((*rights)?, &mut numbers);
            Some(User {
                allowed: allowed.into(),
                turns: Semaphore::new(half),
            })
        });
        // Their threads end if this fails halfway.
        let database = Self {
            users: allowed.collect(),
            readers: Arc::new(Queue::new(users.len())),
            writer: Arc::new(Queue::new(users.len())),
            endpoints,
        };
        for (index, connection) in connections.into_iter().enumerate() {
            let connection = Connection::new(connection, index == 0).map_err(text)?;
            match index {
                0 => {
                    let jobs = database.writer.clone();
                    start_thread(move || writer::work(&connection, &jobs))?;
                }
                _ => {
                    let jobs = database.readers.clone();
                    start_thread(move || reader::work(&connection, &jobs))?;
                }
            }
        }
        Ok(database)
    }

    /// The admin dashboard's user, for [`Self::run`]: one that only reads, or one
    /// that also writes. Neither can change tables or use the server's own.
    pub fn dashboard(&self, writes: bool) -> usize {
        self.endpoints + usize::from(writes)
    }

    /// The owner's, for [`Self::run`], if there is one.
    pub fn owner(&self) -> usize {
        self.endpoints + 2
    }

    fn user(&self, index: usize) -> Answer<&User> {
        let user = self.users.get(index).and_then(Option::as_ref);
        user.ok_or_else(|| Problem::new("this endpoint has no \"db\""))
    }

    /// Runs all or none of the queries, on one state of the database. Returns a JSON
    /// list with a result for each.
    pub async fn run(&self, user: usize, queries: Vec<Query>, until: Instant) -> Answer<String> {
        let (index, user) = (user, self.user(user)?);
        let cancel = Cancel(Arc::default());
        let terms = Terms {
            allowed: user.allowed.clone(),
            until,
            is_cancelled: cancel.0.clone(),
        };
        let writes = queries.iter().any(|query| starts_like_a_write(&query.text));
        let queries = if writes && user.allowed.can_write() {
            queries
        } else {
            let _turn = user.turns.acquire().await.expect("is never closed");
            let (reply, answer) = oneshot::channel();
            let read = Read {
                queries,
                terms: terms.clone(),
                reply,
            };
            self.readers.push(index, read);
            match answer.await.map_err(gone)?? {
                Reading::Results(results) => return Ok(results),
                Reading::NeedsWriter(queries) => queries,
            }
        };
        let (reply, answer) = oneshot::channel();
        let task = Task::Queries(queries, reply);
        self.writer.push(index, Job { terms, task });
        answer.await.map_err(gone)?
    }

    /// Waits until nothing else writes, and keeps it that way. Dropping the result
    /// undoes everything.
    pub async fn begin(&self, user: usize, until: Instant) -> Answer<Transaction> {
        let (index, user) = (user, self.user(user)?);
        if !user.allowed.can_write() {
            return Err(Problem::new(
                "this endpoint has nothing under \"db.write\", so it needs no transaction. To read from one state of the database, use db.batch",
            ));
        }
        let cancel = Cancel(Arc::default());
        let terms = Terms {
            allowed: user.allowed.clone(),
            until,
            is_cancelled: cancel.0.clone(),
        };
        let (started, starting) = oneshot::channel();
        let task = Task::Transaction(started);
        self.writer.push(index, Job { terms, task });
        let steps = starting.await.map_err(gone)??;
        Ok(Transaction::new(steps, cancel))
    }
}

/// Saves a look at a reading connection. If this is wrong, that one notices.
pub fn starts_like_a_write(sql: &str) -> bool {
    let word = sql.trim_start().split(|c: char| !c.is_ascii_alphabetic());
    let word = word.into_iter().next().unwrap_or_default();
    ["insert", "update", "delete", "replace"]
        .iter()
        .any(|write| word.eq_ignore_ascii_case(write))
}
