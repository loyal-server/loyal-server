//! Queries that only read. Several run at the same time, also during writes.

use tokio::sync::oneshot;

use super::connection::{Connection, Terms};
use super::queue::Queue;
use super::{Answer, Problem, Query};

pub struct Read {
    pub queries: Vec<Query>,
    pub terms: Terms,
    pub reply: oneshot::Sender<Answer<Reading>>,
}

pub enum Reading {
    Results(String),
    /// One of them writes, so nothing was done.
    NeedsWriter(Vec<Query>),
}

pub fn work(connection: &Connection, jobs: &Queue<Read>) {
    while let Some(job) = jobs.next() {
        let Read {
            queries,
            terms,
            reply,
        } = job;
        if terms.is_over() {
            let _ = reply.send(Err(Problem::too_late()));
            continue;
        }
        // One alone sees a single state anyway.
        let result = match queries.len() {
            1 => connection.run(&queries, &terms),
            _ => {
                let begun = connection.command("BEGIN");
                let result = begun.and_then(|()| connection.run(&queries, &terms));
                if connection.is_in_transaction() {
                    let _ = connection.command("ROLLBACK");
                }
                result
            }
        };
        let _ = reply.send(result.map(|results| match results {
            Some(results) => Reading::Results(results),
            None => Reading::NeedsWriter(queries),
        }));
    }
}
