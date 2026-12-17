//! Queries from endpoints. The text of a query comes from a worker, which can be
//! under an attacker's control, so SQLite is told for each what it may touch.
//!
//! Every connection belongs to a thread. Several only read, and one writes,
//! since SQLite allows one writer at a time.

mod rights;
mod rows;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rusqlite::hooks::AuthContext;
use rusqlite::types::Null;
use rusqlite::{Connection, ErrorCode};
use serde::Deserialize;
use tokio::sync::{Semaphore, oneshot};

use crate::{Result, text};
use rights::Allowed;
pub use rights::{Rights, Schema};

/// How many prepared queries a connection keeps, and the longest among them.
const KEPT: usize = 200;
const LONGEST_KEPT: usize = 10_000;
/// SQLite asks whether to go on after this many steps, a fraction of a millisecond.
const STEPS: i32 = 1000;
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

/// What a connection works on. SQLite asks about it while a query runs, so it is
/// never locked during a call to SQLite.
struct Current {
    /// `None` is for the server's own.
    allowed: Option<Arc<Allowed>>,
    until: Instant,
    is_cancelled: Arc<AtomicBool>,
    /// Says more than SQLite's "not authorized".
    refused: Option<String>,
}

struct Job {
    queries: Vec<Query>,
    allowed: Arc<Allowed>,
    until: Instant,
    is_cancelled: Arc<AtomicBool>,
    reply: oneshot::Sender<std::result::Result<Done, Problem>>,
}

enum Done {
    /// The results of all queries, as JSON.
    Results(String),
    /// One of them writes, so nothing was done.
    NeedsWriter(Vec<Query>),
}

pub struct Database {
    readers: mpsc::Sender<Job>,
    writer: mpsc::Sender<Job>,
    /// One for each endpoint, `None` if it has no access.
    users: Vec<Option<User>>,
}

/// Cancels the job when its caller no longer waits.
struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Database {
    /// The first connection is for writing. `names` are those of the users.
    pub(crate) fn start(
        mut connections: Vec<Connection>,
        users: &[(&str, Option<&Rights>)],
    ) -> Result<Self> {
        let schema = Schema::read(&connections[0]).map_err(text)?;
        let problems = users.iter().flat_map(|(name, rights)| {
            let missing = rights.map(|rights| schema.missing(rights));
            (missing.unwrap_or_default().into_iter())
                .map(move |missing| format!("{name}: {missing}"))
        });
        let problems: Vec<_> = problems.collect();
        if !problems.is_empty() {
            return Err(problems.join("\n"));
        }
        let readers = connections.split_off(1);
        let half = (readers.len() / 2).max(1);
        // The same rights have the same number, and so share prepared queries.
        let mut numbers = HashMap::new();
        let users = users.iter().map(|(_, rights)| {
            let allowed = schema.allowed((*rights)?, &mut numbers);
            Some(User {
                allowed: allowed.into(),
                turns: Semaphore::new(half),
            })
        });
        let users = users.collect();
        Ok(Self {
            writer: start_threads(connections, true)?,
            readers: start_threads(readers, false)?,
            users,
        })
    }

    /// Runs all or none of the queries, on one state of the database. Returns a JSON
    /// list with a result for each.
    pub async fn run(
        &self,
        user: usize,
        queries: Vec<Query>,
        until: Instant,
    ) -> std::result::Result<String, Problem> {
        let user = self.users.get(user).and_then(Option::as_ref);
        let user = user.ok_or_else(|| Problem::new("this endpoint has no \"db\""))?;
        let writes = queries.iter().any(|query| starts_like_a_write(&query.text));
        let queries = if writes && user.allowed.can_write() {
            queries
        } else {
            let _turn = user.turns.acquire().await.expect("is never closed");
            match self.send(&self.readers, user, queries, until).await? {
                Done::Results(results) => return Ok(results),
                Done::NeedsWriter(queries) => queries,
            }
        };
        match self.send(&self.writer, user, queries, until).await? {
            Done::Results(results) => Ok(results),
            Done::NeedsWriter(_) => unreachable!("this was the writer"),
        }
    }

    async fn send(
        &self,
        threads: &mpsc::Sender<Job>,
        user: &User,
        queries: Vec<Query>,
        until: Instant,
    ) -> std::result::Result<Done, Problem> {
        let (reply, answer) = oneshot::channel();
        let cancel = Cancel(Arc::default());
        let job = Job {
            queries,
            allowed: user.allowed.clone(),
            until,
            is_cancelled: cancel.0.clone(),
            reply,
        };
        let gone = || Problem {
            is_ours: true,
            ..Problem::new("the database is closed")
        };
        threads.send(job).map_err(|_| gone())?;
        answer.await.map_err(|_| gone())?
    }
}

/// Saves a look at a reading connection. If this is wrong, that one notices.
fn starts_like_a_write(sql: &str) -> bool {
    let word = sql.trim_start().split(|c: char| !c.is_ascii_alphabetic());
    let word = word.into_iter().next().unwrap_or_default();
    ["insert", "update", "delete", "replace"]
        .iter()
        .any(|write| word.eq_ignore_ascii_case(write))
}

/// The threads end when nobody can send any more.
fn start_threads(connections: Vec<Connection>, can_write: bool) -> Result<mpsc::Sender<Job>> {
    let (send, jobs) = mpsc::channel::<Job>();
    let jobs = Arc::new(Mutex::new(jobs));
    for connection in connections {
        let mut worker = Worker::new(connection, can_write).map_err(text)?;
        let jobs = jobs.clone();
        let thread = std::thread::Builder::new().name("database".into());
        let running = thread.spawn(move || {
            loop {
                // One waits for the next job, and the others for their turn to.
                let Ok(job) = jobs.lock().unwrap().recv() else {
                    return;
                };
                worker.work(job);
            }
        });
        running.map_err(|error| format!("cannot start a thread: {error}"))?;
    }
    Ok(send)
}

struct Worker {
    connection: Connection,
    current: Arc<Mutex<Current>>,
    can_write: bool,
}

impl Worker {
    fn new(mut connection: Connection, can_write: bool) -> rusqlite::Result<Self> {
        let current = Arc::new(Mutex::new(Current {
            allowed: None,
            until: Instant::now(),
            is_cancelled: Arc::default(),
            refused: None,
        }));
        connection.set_prepared_statement_cache_capacity(KEPT);
        let shared = current.clone();
        connection.authorizer(Some(move |context: AuthContext| {
            let mut current = shared.lock().unwrap();
            let refusal = match &current.allowed {
                None => None,
                Some(allowed) => allowed.refusal(context.action),
            };
            match refusal {
                None => rusqlite::hooks::Authorization::Allow,
                Some(refusal) => {
                    current.refused = Some(refusal);
                    rusqlite::hooks::Authorization::Deny
                }
            }
        }))?;
        let shared = current.clone();
        let is_over = move || {
            let current = shared.lock().unwrap();
            current.allowed.is_some()
                && (current.is_cancelled.load(Ordering::Relaxed) || Instant::now() > current.until)
        };
        connection.progress_handler(STEPS, Some(is_over))?;
        Ok(Self {
            connection,
            current,
            can_write,
        })
    }

    fn work(&mut self, job: Job) {
        let Job {
            queries,
            allowed,
            until,
            is_cancelled,
            reply,
        } = job;
        if is_cancelled.load(Ordering::Relaxed) {
            return;
        }
        if Instant::now() > until {
            let _ = reply.send(Err(Problem::too_late()));
            return;
        }
        *self.current.lock().unwrap() = Current {
            allowed: Some(allowed.clone()),
            until,
            is_cancelled,
            refused: None,
        };
        let result = self.run(&queries, &allowed);
        let refused = {
            let mut current = self.current.lock().unwrap();
            current.allowed = None;
            current.refused.take()
        };
        if !self.connection.is_autocommit() {
            // Also after a transaction that only read, where it makes no difference.
            let _ = self.connection.execute_batch("ROLLBACK");
        }
        let _ = reply.send(match (result, refused) {
            (Ok(Some(results)), _) => Ok(Done::Results(results)),
            (Ok(None), _) => Ok(Done::NeedsWriter(queries)),
            (Err(_), Some(refused)) => Err(Problem::new(refused)),
            (Err(problem), None) => Err(problem),
        });
    }

    /// For the server's own commands, to which the rules do not apply.
    fn own(&self, sql: &str) -> rusqlite::Result<()> {
        let allowed = self.current.lock().unwrap().allowed.take();
        let result = (self.connection.prepare_cached(sql)).and_then(|mut query| query.execute([]));
        self.current.lock().unwrap().allowed = allowed;
        result.map(drop)
    }

    /// `None` if this needs the connection that can write.
    fn run(
        &self,
        queries: &[Query],
        allowed: &Allowed,
    ) -> std::result::Result<Option<String>, Problem> {
        // One alone is a transaction anyway.
        let is_several = queries.len() > 1;
        if is_several {
            self.own(match self.can_write {
                true => "BEGIN IMMEDIATE",
                false => "BEGIN",
            })?;
        }
        let mut results = String::from("[");
        for query in queries {
            if results.len() > 1 {
                results.push(',');
            }
            if !self.query(query, allowed, &mut results)? {
                return Ok(None);
            }
        }
        if is_several {
            self.own("COMMIT")?;
        }
        results.push(']');
        Ok(Some(results))
    }

    fn query(
        &self,
        query: &Query,
        allowed: &Allowed,
        results: &mut String,
    ) -> std::result::Result<bool, Problem> {
        if query.text.contains('\0') {
            return Err(Problem::new("the query contains a zero character"));
        }
        // SQLite checks the rights when it prepares a query. One with other rights
        // must not find it among those that are kept, so their number is part of
        // its text.
        let sql = format!("{}\n--{}", query.text, allowed.number);
        let (mut kept, mut single);
        let statement = if sql.len() <= LONGEST_KEPT {
            kept = self.connection.prepare_cached(&sql)?;
            &mut *kept
        } else {
            single = self.connection.prepare(&sql)?;
            &mut single
        };
        let is_write = !statement.readonly();
        if is_write && !self.can_write {
            return Ok(false);
        }
        let (needed, given) = (statement.parameter_count(), query.values.len());
        if needed != given {
            return Err(Problem::new(format!(
                "the query has places for {needed} values, but {given} were given"
            )));
        }
        for (index, value) in query.values.iter().enumerate() {
            let place = index + 1;
            match value {
                Value::Null => statement.raw_bind_parameter(place, Null),
                Value::Whole(number) => statement.raw_bind_parameter(place, number),
                Value::Number(number) => statement.raw_bind_parameter(place, number),
                Value::Text(text) => statement.raw_bind_parameter(place, text),
                Value::Bytes(bytes) => statement.raw_bind_parameter(place, bytes),
            }?;
        }
        rows::write(statement, query.want, results)?;
        // SQLite keeps the number of the last write.
        let changes = if is_write {
            self.connection.changes()
        } else {
            0
        };
        *results += &format!(",\"changes\":{changes}}}");
        Ok(true)
    }
}
