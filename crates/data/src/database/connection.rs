//! One connection, and the rules for each query on it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rusqlite::hooks::{AuthContext, Authorization};
use rusqlite::types::Null;

use super::rights::Allowed;
use super::{Problem, Query, Value, rows};

/// How many prepared queries a connection keeps, and the longest among them.
const KEPT: usize = 200;
const LONGEST_KEPT: usize = 10_000;
/// SQLite asks whether to go on after this many steps, a fraction of a millisecond.
const STEPS: i32 = 1000;

/// Who runs something, and for how long.
#[derive(Clone)]
pub struct Terms {
    pub allowed: Arc<Allowed>,
    pub until: Instant,
    /// Nobody waits for the result any more.
    pub is_cancelled: Arc<AtomicBool>,
}

impl Terms {
    pub fn is_cancelled(&self) -> bool {
        self.is_cancelled.load(Ordering::Relaxed)
    }

    pub fn is_over(&self) -> bool {
        self.is_cancelled() || Instant::now() > self.until
    }
}

/// What the connection works on. SQLite asks about it while a query runs, so it is
/// never locked during a call to SQLite.
#[derive(Default)]
struct Current {
    /// `None` is for the server's own.
    terms: Option<Terms>,
    /// Says more than SQLite's "not authorized".
    refused: Option<String>,
}

pub struct Connection {
    sqlite: rusqlite::Connection,
    current: Arc<Mutex<Current>>,
    can_write: bool,
}

impl Connection {
    pub fn new(mut sqlite: rusqlite::Connection, can_write: bool) -> rusqlite::Result<Self> {
        let current = Arc::new(Mutex::new(Current::default()));
        sqlite.set_prepared_statement_cache_capacity(KEPT);
        let shared = current.clone();
        sqlite.authorizer(Some(move |context: AuthContext| {
            let mut current = shared.lock().unwrap();
            let refusal =
                (current.terms.as_ref()).and_then(|terms| terms.allowed.refusal(context.action));
            match refusal {
                None => Authorization::Allow,
                Some(refusal) => {
                    current.refused = Some(refusal);
                    Authorization::Deny
                }
            }
        }))?;
        let shared = current.clone();
        let is_over = move || {
            let current = shared.lock().unwrap();
            current.terms.as_ref().is_some_and(Terms::is_over)
        };
        sqlite.progress_handler(STEPS, Some(is_over))?;
        Ok(Self {
            sqlite,
            current,
            can_write,
        })
    }

    /// For the server's own commands, to which no rules apply.
    pub fn command(&self, sql: &str) -> Result<(), Problem> {
        let mut command = self.sqlite.prepare_cached(sql)?;
        command.execute([])?;
        Ok(())
    }

    pub fn is_in_transaction(&self) -> bool {
        !self.sqlite.is_autocommit()
    }

    /// The results of all queries as JSON, or `None` if one of them needs the
    /// connection that can write.
    pub fn run(&self, queries: &[Query], terms: &Terms) -> Result<Option<String>, Problem> {
        *self.current.lock().unwrap() = Current {
            terms: Some(terms.clone()),
            refused: None,
        };
        let result = self.run_all(queries, &terms.allowed);
        let current = std::mem::take(&mut *self.current.lock().unwrap());
        match (result, current.refused) {
            (Err(_), Some(refused)) => Err(Problem::new(refused)),
            (result, _) => result,
        }
    }

    fn run_all(&self, queries: &[Query], allowed: &Allowed) -> Result<Option<String>, Problem> {
        let mut results = String::from("[");
        for query in queries {
            if results.len() > 1 {
                results.push(',');
            }
            if !self.query(query, allowed, &mut results)? {
                return Ok(None);
            }
        }
        results.push(']');
        Ok(Some(results))
    }

    fn query(
        &self,
        query: &Query,
        allowed: &Allowed,
        results: &mut String,
    ) -> Result<bool, Problem> {
        if query.text.contains('\0') {
            return Err(Problem::new("the query contains a zero character"));
        }
        // SQLite checks the rights when it prepares a query. One with other rights
        // must not find it among those that are kept, so their number is part of
        // its text.
        let sql = format!("{}\n--{}", query.text, allowed.number);
        let (mut kept, mut single);
        let statement = if sql.len() <= LONGEST_KEPT {
            kept = self.sqlite.prepare_cached(&sql)?;
            &mut *kept
        } else {
            single = self.sqlite.prepare(&sql)?;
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
        let changes = if is_write { self.sqlite.changes() } else { 0 };
        *results += &format!(",\"changes\":{changes}}}");
        Ok(true)
    }
}
