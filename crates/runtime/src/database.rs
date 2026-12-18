//! Queries of endpoints, as workers send them.

use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use app_data::{Database, Folder, Problem, Query, Rights, looks_like_a_write};
use serde::Deserialize;
use serde_json::json;
use serde_json::value::{RawValue, to_raw_value};
use tokio::sync::Semaphore;

use crate::Result;
use crate::app::Endpoint;
use crate::http::needs_data;
use crate::log::log_error;
use crate::pool::{Caller, Given};
use crate::room::Room;

/// Bytes that the questions and results of all calls together can take, so that
/// many large ones cannot use up the server's memory.
const MAX_HELD: usize = 128 * 1024 * 1024;
/// In one batch.
const MAX_QUERIES: usize = 1000;

pub struct Queries {
    /// `None` if no endpoint uses it and there is none. Only development ever
    /// replaces it.
    database: RwLock<Option<Arc<Database>>>,
    /// The file of each endpoint, with what it may use.
    users: Vec<(String, Option<Rights>)>,
    room: Arc<Semaphore>,
}

/// What a worker asks of the database.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Question {
    /// Needs no transaction.
    Run(Vec<Query>),
    /// Opens a transaction with its first queries. Not the same as `Step`, because
    /// after a transaction has run out of time, the rest must not happen alone.
    Begin(Vec<Query>),
    Step(Vec<Query>),
    Commit(()),
    Undo(()),
}

fn failed(problem: &Problem) -> Box<RawValue> {
    let Problem { code, message, .. } = problem;
    to_raw_value(&json!({ "error": { "code": code, "message": message } })).expect("is plain data")
}

/// An answer that says why there is no better one.
pub fn refusal(message: &str) -> Given {
    Given {
        json: failed(&Problem::new(message)),
        room: None,
    }
}

impl Queries {
    pub fn start(data: Option<&Folder>, endpoints: &[Endpoint]) -> Result<Self> {
        let users = endpoints
            .iter()
            .map(|one| (one.file.clone(), one.db.clone()));
        let queries = Self {
            database: RwLock::default(),
            users: users.collect(),
            room: Arc::new(Semaphore::new(MAX_HELD)),
        };
        // The dashboard also shows data that no endpoint uses.
        let is_used = queries.users.iter().any(|(_, rights)| rights.is_some());
        if is_used || data.is_some_and(Folder::has_data) {
            let database = data.ok_or_else(needs_data)?.open(&queries.users())?;
            *queries.database.write().unwrap() = Some(database.into());
        }
        Ok(queries)
    }

    fn users(&self) -> Vec<(&str, Option<&Rights>)> {
        let users = self.users.iter();
        users
            .map(|(name, rights)| (name.as_str(), rights.as_ref()))
            .collect()
    }

    /// For development: continues with other data, and makes
    /// [`Self::answer_owner`] work.
    pub fn switch_to(&self, data: &Folder) -> Result<()> {
        let database = data.open_with_owner(&self.users())?;
        *self.database.write().unwrap() = Some(database.into());
        Ok(())
    }

    /// For the admin dashboard: reads every table, or with `writes`, also writes
    /// them. Returns a JSON list with a result for each query.
    pub async fn dashboard(
        &self,
        writes: bool,
        queries: Vec<Query>,
        until: Instant,
    ) -> std::result::Result<String, Problem> {
        let database = self.database.read().unwrap().clone();
        let database = database.ok_or_else(|| Problem::new("the app has no database"))?;
        database
            .run(database.dashboard(writes), queries, until)
            .await
    }

    /// Like [`Self::answer`], but with all tables. Refuses everything unless
    /// [`Self::switch_to`] was used.
    pub async fn answer_owner(&self, caller: Caller, question: Question, size: usize) -> Given {
        let handler = self.users.len() + 2;
        self.answer(Caller { handler, ..caller }, question, size)
            .await
    }

    /// Gives `{ results: [...] }` or `{ error: { code, message } }`. `size` is that
    /// of the question.
    pub async fn answer(&self, caller: Caller, question: Question, size: usize) -> Given {
        let busy = || refusal("the server is busy with too much other data");
        let mut room = Room::new(&self.room);
        if !room.take(size) {
            return busy();
        }
        let writes = match &question {
            Question::Run(queries) => queries.iter().any(|query| looks_like_a_write(&query.text)),
            Question::Undo(()) => false,
            _ => true,
        };
        let asked = Instant::now();
        let answer = self.ask(&caller, question).await;
        if let Some(writing) = caller.writing.as_ref().filter(|_| writes) {
            writing.fetch_add(asked.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        match answer {
            Ok(results) => {
                if !room.take(results.len()) {
                    return busy();
                }
                let json = format!("{{\"results\":{results}}}");
                Given {
                    json: RawValue::from_string(json).expect("was just written"),
                    room: room.held,
                }
            }
            Err(problem) => {
                if problem.is_ours {
                    log_error!("the database failed: {}", problem.message);
                }
                Given {
                    json: failed(&problem),
                    room: None,
                }
            }
        }
    }

    async fn ask(
        &self,
        caller: &Caller,
        question: Question,
    ) -> std::result::Result<String, Problem> {
        if let Question::Run(queries) | Question::Begin(queries) | Question::Step(queries) =
            &question
            && queries.len() > MAX_QUERIES
        {
            let problem = format!("a batch can have at most {MAX_QUERIES} queries");
            return Err(Problem::new(problem));
        }
        let database = self.database.read().unwrap().clone();
        let Some(database) = database else {
            return Err(Problem::new("this app has no database"));
        };
        if let Question::Run(queries) = question {
            return database.run(caller.handler, queries, caller.until).await;
        }
        let none = || Problem::new("there is no transaction");
        let mut transaction = caller.transaction.lock().await;
        let queries = match question {
            Question::Undo(()) => {
                *transaction = None;
                return Ok("[]".into());
            }
            Question::Commit(()) => {
                let transaction = transaction.take().ok_or_else(none)?;
                transaction.commit().await?;
                return Ok("[]".into());
            }
            Question::Begin(queries) => {
                if transaction.is_some() {
                    return Err(Problem::new("a transaction is already open"));
                }
                *transaction = Some(database.begin(caller.handler, caller.until).await?);
                queries
            }
            Question::Run(queries) | Question::Step(queries) => queries,
        };
        let transaction = transaction.as_ref().ok_or_else(none)?;
        transaction.run(queries).await
    }
}
