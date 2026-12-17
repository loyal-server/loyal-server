//! Everything that writes, one after another. What waits at the same time shares
//! one commit, because a commit has to wait for the disk.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use super::connection::{Connection, Terms};
use super::queue::Queue;
use super::rows::MAX_RESULTS;
use super::{Answer, Cancel, Problem, Query};

/// How long a transaction may hold up all others.
pub const TRANSACTION_TIME: Duration = Duration::from_secs(1);
/// When a commit no longer waits for more to share it.
const LONGEST: Duration = Duration::from_millis(5);
const MOST: usize = 500;
/// What takes longer gets a commit of its own, so that others do not wait for it.
const PATIENCE: Duration = Duration::from_millis(50);

pub struct Job {
    pub terms: Terms,
    pub task: Task,
}

pub enum Task {
    /// All or none of these.
    Queries(Vec<Query>, oneshot::Sender<Answer<String>>),
    /// Gets what to do step by step, once it has its turn.
    Transaction(oneshot::Sender<Answer<mpsc::Sender<Step>>>),
}

pub enum Step {
    Run(Vec<Query>, oneshot::Sender<Answer<String>>),
    Commit(oneshot::Sender<Answer<()>>),
}

/// Changes that only this caller sees until they are committed.
pub struct Transaction {
    steps: mpsc::Sender<Step>,
    _cancel: Cancel,
}

impl Transaction {
    pub(super) fn new(steps: mpsc::Sender<Step>, cancel: Cancel) -> Self {
        Self {
            steps,
            _cancel: cancel,
        }
    }

    async fn step<T>(&self, step: impl FnOnce(oneshot::Sender<Answer<T>>) -> Step) -> Answer<T> {
        let over = || {
            let most = TRANSACTION_TIME.as_secs();
            Problem::new(format!(
                "the transaction is over, and has changed nothing. It can take at most {most} s"
            ))
        };
        let (reply, answer) = oneshot::channel();
        self.steps.send(step(reply)).map_err(|_| over())?;
        answer.await.map_err(|_| over())?
    }

    /// Like [`Database::run`](super::Database::run). If it fails, the transaction
    /// can still go on.
    pub async fn run(&self, queries: Vec<Query>) -> Answer<String> {
        self.step(|reply| Step::Run(queries, reply)).await
    }

    pub async fn commit(self) -> Answer<()> {
        self.step(Step::Commit).await
    }
}

pub fn work(connection: &Connection, jobs: &Queue<Job>) {
    while let Some(Job { terms, task }) = jobs.next() {
        match task {
            Task::Transaction(started) => transaction(connection, &terms, started),
            Task::Queries(queries, reply) => {
                let first = Write {
                    terms,
                    queries,
                    reply,
                    is_alone: false,
                };
                writes(connection, first, jobs);
            }
        }
        if connection.is_in_transaction() {
            let _ = connection.command("ROLLBACK");
        }
    }
}

/// One whose queries are known from the start, so it can also run again.
struct Write {
    terms: Terms,
    queries: Vec<Query>,
    reply: oneshot::Sender<Answer<String>>,
    /// Must not share its commit.
    is_alone: bool,
}

/// Runs the first one, and others that wait, with as few commits as possible.
fn writes(connection: &Connection, first: Write, jobs: &Queue<Job>) {
    let mut waiting = VecDeque::from([first]);
    let mut can_join = true;
    while !waiting.is_empty() {
        group(connection, &mut waiting, can_join.then_some(jobs));
        can_join = false;
    }
}

fn next_write(jobs: &Queue<Job>) -> Option<Write> {
    let job = jobs.next_if(|job| matches!(job.task, Task::Queries(..)))?;
    match job.task {
        Task::Queries(queries, reply) => Some(Write {
            terms: job.terms,
            queries,
            reply,
            is_alone: false,
        }),
        Task::Transaction(_) => unreachable!("was left there"),
    }
}

/// Runs one transaction with some of `waiting`, and answers those. What has to run
/// again is in `waiting` afterwards.
fn group(connection: &Connection, waiting: &mut VecDeque<Write>, jobs: Option<&Queue<Job>>) {
    let begun = Instant::now();
    if let Err(problem) = connection.command("BEGIN IMMEDIATE") {
        for write in waiting.drain(..) {
            let _ = write.reply.send(Err(problem.clone()));
        }
        return;
    }
    let mut done: Vec<(Write, String)> = Vec::new();
    let mut size = 0;
    loop {
        let has_space = done.len() < MOST && size < MAX_RESULTS && begun.elapsed() < LONGEST;
        let next = match waiting.front() {
            Some(next) if next.is_alone && !done.is_empty() => None,
            Some(_) => waiting.pop_front(),
            None if has_space && !done.iter().any(|(write, _)| write.is_alone) => {
                jobs.and_then(next_write)
            }
            None => None,
        };
        let Some(mut write) = next else {
            break;
        };
        if write.terms.is_over() {
            let _ = write.reply.send(Err(Problem::too_late()));
            continue;
        }
        let mut terms = write.terms.clone();
        if !done.is_empty() {
            terms.until = terms.until.min(Instant::now() + PATIENCE);
        }
        match in_savepoint(connection, &write.queries, &terms) {
            Ok(results) => {
                size += results.len();
                done.push((write, results));
            }
            // Only its patience is over, not its time.
            Err(_) if terms.is_over() && !write.terms.is_over() => {
                write.is_alone = true;
                waiting.push_back(write);
            }
            Err(problem) => drop(write.reply.send(Err(problem))),
        }
        // SQLite undoes everything if it has to stop in the middle of a write, or
        // if the disk is full. Nobody has been told that the others are done.
        if !connection.is_in_transaction() {
            return again(waiting, done);
        }
    }
    match connection.command("COMMIT") {
        Ok(()) => {
            for (write, results) in done {
                let _ = write.reply.send(Ok(results));
            }
        }
        Err(problem) => {
            if connection.is_in_transaction() {
                let _ = connection.command("ROLLBACK");
            }
            // Some foreign keys are only checked now, and it does not say whose.
            if done.len() > 1 && !problem.is_ours {
                done.iter_mut().for_each(|(write, _)| write.is_alone = true);
                return again(waiting, done);
            }
            for (write, _) in done {
                let _ = write.reply.send(Err(problem.clone()));
            }
        }
    }
}

/// In the same order as before.
fn again(waiting: &mut VecDeque<Write>, done: Vec<(Write, String)>) {
    for (write, _) in done.into_iter().rev() {
        waiting.push_front(write);
    }
}

/// If this fails, what came before is still there, unless everything had to be
/// undone. Then the connection is no longer in a transaction.
fn in_savepoint(connection: &Connection, queries: &[Query], terms: &Terms) -> Answer<String> {
    connection.command("SAVEPOINT one")?;
    let result = connection.run(queries, terms);
    if !connection.is_in_transaction() {
        return Err(result
            .err()
            .unwrap_or_else(|| Problem::new("the write was undone")));
    }
    let undone = match result {
        Ok(_) => Ok(()),
        Err(_) => connection.command("ROLLBACK TO one"),
    };
    if let Err(problem) = undone.and_then(|()| connection.command("RELEASE one")) {
        // Otherwise a later commit would include what is reported as failed.
        let _ = connection.command("ROLLBACK");
        return Err(problem);
    }
    result.map(|results| results.expect("this connection can write"))
}

/// Ends with its time, or when the caller has dropped its end.
fn transaction(
    connection: &Connection,
    terms: &Terms,
    started: oneshot::Sender<Answer<mpsc::Sender<Step>>>,
) {
    if terms.is_over() {
        let _ = started.send(Err(Problem::too_late()));
        return;
    }
    if let Err(problem) = connection.command("BEGIN IMMEDIATE") {
        let _ = started.send(Err(problem));
        return;
    }
    let mut terms = terms.clone();
    terms.until = terms.until.min(Instant::now() + TRANSACTION_TIME);
    let (send, steps) = mpsc::channel();
    if started.send(Ok(send)).is_err() {
        return;
    }
    loop {
        let left = terms.until.saturating_duration_since(Instant::now());
        match steps.recv_timeout(left) {
            Ok(Step::Run(queries, reply)) => {
                let result = in_savepoint(connection, &queries, &terms);
                // Without an answer, it says that the transaction is over.
                if terms.is_over() {
                    return;
                }
                let _ = reply.send(result);
                if !connection.is_in_transaction() {
                    return;
                }
            }
            Ok(Step::Commit(reply)) => {
                let _ = reply.send(connection.command("COMMIT"));
                return;
            }
            // Its time is over, or nobody is there.
            Err(_) => return,
        }
    }
}
