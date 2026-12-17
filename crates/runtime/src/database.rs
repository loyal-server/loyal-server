//! Queries of endpoints, as workers send them.

use std::sync::Arc;

use app_data::{Database, Folder, Problem, Query};
use serde_json::json;
use serde_json::value::{RawValue, to_raw_value};
use tokio::sync::Semaphore;

use crate::Result;
use crate::app::Endpoint;
use crate::http::needs_data;
use crate::log::log;
use crate::pool::{Caller, Given};
use crate::room::Room;

/// Bytes that the questions and results of all calls together can take, so that
/// many large ones cannot use up the server's memory.
const MAX_HELD: usize = 128 * 1024 * 1024;
/// In one batch.
const MAX_QUERIES: usize = 1000;

pub struct Queries {
    /// `None` if no endpoint uses it.
    database: Option<Database>,
    room: Arc<Semaphore>,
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
            .map(|one| (one.file.as_str(), one.db.as_ref()));
        let users: Vec<_> = users.collect();
        let database = match users.iter().any(|(_, rights)| rights.is_some()) {
            true => Some(data.ok_or_else(needs_data)?.open(&users)?),
            false => None,
        };
        Ok(Self {
            database,
            room: Arc::new(Semaphore::new(MAX_HELD)),
        })
    }

    /// Gives `{ results: [...] }` or `{ error: { code, message } }`. `size` is that
    /// of the question.
    pub async fn answer(&self, caller: Caller, queries: Vec<Query>, size: usize) -> Given {
        let busy = || refusal("the server is busy with too much other data");
        let mut room = Room::new(&self.room);
        if !room.take(size) {
            return busy();
        }
        if queries.len() > MAX_QUERIES {
            return refusal(&format!("a batch can have at most {MAX_QUERIES} queries"));
        }
        let Some(database) = &self.database else {
            return refusal("this app has no database");
        };
        match database.run(caller.handler, queries, caller.until).await {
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
                    log!("the database failed: {}", problem.message);
                }
                Given {
                    json: failed(&problem),
                    room: None,
                }
            }
        }
    }
}
