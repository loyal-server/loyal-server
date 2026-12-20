//! Keeps workers running, hands them calls, and kills those that misbehave.

use std::fs::File;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use app_data::Transaction;
use engine::Limits;
use sandbox::Handover;
use serde_json::value::RawValue;
use tokio::process::Child;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::Result;
use crate::auth::Identity;
use crate::env::Env;
use crate::load::{last_words, pair, spawn};
use crate::log::{log_error, log_warn};
use crate::queue::{Permit, Queue};
use crate::request::{self, Writing};
use crate::settings::Values;
use crate::wire::{Call, Connection, FromWorker, Reply, Requests, ToWorker};

/// How long past its time limit a call may take before its worker is killed.
const GRACE: Duration = Duration::from_millis(250);
const START_TIME: Duration = Duration::from_secs(10);
/// A spare worker usually takes over in much less.
const REPLACE_TIME: Duration = Duration::from_secs(2);
/// How long a call waits for a free runtime, and how many may wait.
pub const QUEUE_TIME: Duration = Duration::from_secs(5);
const MAX_QUEUE: usize = 1024;
/// Workers are replaced now and then, because a fresh runtime does not remove an
/// attacker who has escaped V8.
const MAX_CALLS: u64 = 10_000;
const MAX_AGE: Duration = Duration::from_secs(60 * 60);

#[derive(clap::Args, Clone, Debug)]
pub struct Options {
    /// Worker processes [default: one per processor, at most 8]
    #[arg(long)]
    pub workers: Option<usize>,
    /// Calls that each worker can run at the same time
    #[arg(long, default_value_t = 16)]
    pub calls_per_worker: usize,
    /// Most memory one worker may use, in MB. Needs a systemd service with
    /// Delegate=yes, such as the command systemd prints
    #[cfg(target_os = "linux")]
    #[arg(long)]
    pub worker_memory: Option<u64>,
}

impl Options {
    /// For one developer: a single worker, and one to replace it.
    pub fn small() -> Self {
        Self {
            workers: Some(1),
            calls_per_worker: 16,
            #[cfg(target_os = "linux")]
            worker_memory: None,
        }
    }

    /// How many calls can run at the same time.
    pub fn runtimes(&self) -> usize {
        self.workers() * self.calls_per_worker.max(1)
    }

    fn workers(&self) -> usize {
        let processors = std::thread::available_parallelism().map_or(1, |count| count.get());
        self.workers.unwrap_or(processors.min(8)).max(1)
    }
}

pub enum Refused {
    Busy,
    /// The worker was killed or crashed while it ran this call.
    Stopped,
}

/// Answers what a handler asks during a call. Texts are JSON. Requests come from
/// the worker, so they must be checked like those of an attacker.
pub type Answer =
    Arc<dyn Fn(Caller, String) -> Pin<Box<dyn Future<Output = Given> + Send>> + Send + Sync>;

/// The call that asks.
#[derive(Clone)]
pub struct Caller {
    /// The place of its handler.
    pub handler: usize,
    /// When it is certainly over. Usually it ends by itself a little earlier, and
    /// then nobody waits for the answer any more.
    pub until: Instant,
    /// What is still open here when the call ends is undone.
    pub transaction: Arc<Mutex<Option<Transaction>>>,
    /// Of the request that made the call.
    pub writing: Option<Writing>,
}

pub struct Given {
    pub json: Box<RawValue>,
    /// Let go when the worker has the answer.
    pub room: Option<OwnedSemaphorePermit>,
}

/// What every call of a pool gets.
#[derive(Clone, Default)]
pub struct Rules {
    /// Only used by calls that may ask for something.
    pub answer: Option<Answer>,
    pub env: Env,
    pub values: Values,
}

/// What one call is about.
pub struct Passed {
    pub input: Box<RawValue>,
    /// `None` for visitors.
    pub caller: Option<Identity>,
}

impl From<Box<RawValue>> for Passed {
    fn from(input: Box<RawValue>) -> Self {
        Self {
            input,
            caller: None,
        }
    }
}

/// What one call may use.
#[derive(Debug, Clone, Copy)]
pub struct Terms {
    pub time: Duration,
    /// Bytes of heap, and as many again for `ArrayBuffer`s.
    pub memory: usize,
    /// Whether it may get a runtime that an earlier call of the same handler has
    /// used, and leave it for the next.
    pub reuse: bool,
    /// What the handler may ask for.
    pub requests: Requests,
}

impl Default for Terms {
    fn default() -> Self {
        let Limits { time, heap, .. } = Limits::default();
        Self {
            time,
            memory: heap,
            reuse: false,
            requests: Requests::default(),
        }
    }
}

/// Workers refuse to send more than this at the same time.
const MAX_REQUESTS: usize = 16;

/// How many fresh runtimes are made at the same time, in all workers. That takes
/// much more work than most calls. If every runtime did it at once, the system
/// would let some of them wait for a long time.
type Preparing = Arc<Semaphore>;

struct Job {
    call: Call,
    /// Told when a runtime has taken the call.
    started: oneshot::Sender<()>,
    reply: oneshot::Sender<Reply>,
    /// Held until the worker is done. A client can leave earlier, but its call
    /// goes on.
    permit: Option<Permit>,
    /// Counts the time that the call's request spends on writes.
    writing: Option<Writing>,
}

pub struct Pool {
    queue: Arc<Queue<Job>>,
    rules: Rules,
    tasks: Vec<JoinHandle<()>>,
    /// Workers that take calls.
    running: watch::Receiver<usize>,
}

impl Drop for Pool {
    /// Ends the workers too, since each belongs to a task.
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

struct Worker {
    child: Child,
    sockets: Vec<Connection>,
    #[cfg(target_os = "linux")]
    group: Option<sandbox::cgroup::Group>,
}

/// What every worker is started with.
struct Starter {
    snapshot: File,
    runtimes: usize,
    #[cfg(target_os = "linux")]
    memory: Option<(sandbox::cgroup::Parent, u64)>,
}

impl Starter {
    async fn start(&self) -> Result<Worker> {
        let failed = |error: std::io::Error| error.to_string();
        let (mut sockets, mut theirs) = (Vec::new(), Vec::new());
        for _ in 0..self.runtimes {
            let (a, b) = pair().map_err(failed)?;
            sockets.push(Connection::new(a));
            theirs.push(b);
        }
        #[cfg(target_os = "linux")]
        let group = (self.memory.as_ref())
            .map(|(parent, memory)| parent.group(*memory))
            .transpose()
            .map_err(failed)?;
        let handover = Handover {
            files: vec![self.snapshot.try_clone().map_err(failed)?],
            sockets: theirs,
            #[cfg(target_os = "linux")]
            group: (group.as_ref())
                .map(|group| group.entrance())
                .transpose()
                .map_err(failed)?,
        };
        let mut child = spawn("work", handover).map_err(failed)?;
        let ready = async {
            for socket in &mut sockets {
                match socket.receive().await {
                    Ok(FromWorker::Ready) => {}
                    _ => return false,
                }
            }
            true
        };
        if tokio::time::timeout(START_TIME, ready).await != Ok(true) {
            let _ = child.start_kill();
            return Err(match last_words(&mut child).await {
                words if words.is_empty() => "it did not become ready".into(),
                words => words,
            });
        }
        Ok(Worker {
            child,
            sockets,
            #[cfg(target_os = "linux")]
            group,
        })
    }
}

impl Pool {
    /// Returns once the first worker is ready, or with the reason why none is.
    pub async fn start(snapshot: File, options: &Options, rules: Rules) -> Result<Self> {
        #[cfg(target_os = "linux")]
        let memory = match options.worker_memory {
            Some(mb) => {
                let parent = sandbox::cgroup::Parent::claim().map_err(|error| {
                    format!(
                        "--worker-memory needs a cgroup that the server may manage ({error}), such as in the systemd service that the command systemd prints. In Docker, limit the whole container instead, with docker run --memory"
                    )
                })?;
                Some((parent, mb << 20))
            }
            None => None,
        };
        let starter = Starter {
            snapshot,
            runtimes: options.calls_per_worker.max(1),
            #[cfg(target_os = "linux")]
            memory,
        };
        let first = (starter.start().await).map_err(|error| format!("no worker: {error}"))?;

        // One worker is always loaded and waiting to replace another.
        let (send, spares) = mpsc::channel(1);
        let spares = Arc::new(Mutex::new(spares));
        let queue = Arc::new(Queue::new(MAX_QUEUE));
        let mut tasks = vec![tokio::spawn(keep_spare(starter, first, send))];
        let (send, running) = watch::channel(0);
        let send = Arc::new(send);
        let processors = std::thread::available_parallelism().map_or(1, |count| count.get());
        let preparing = Arc::new(Semaphore::new(processors));
        for place in 0..options.workers() {
            let preparing = preparing.clone();
            let send = send.clone();
            let (spares, queue, rules) = (spares.clone(), queue.clone(), rules.clone());
            // Spread out, so that workers are not all replaced at once.
            let calls = MAX_CALLS + place as u64 * MAX_CALLS / 10;
            tasks.push(tokio::spawn(async move {
                loop {
                    let Some(worker) = spares.lock().await.recv().await else {
                        return;
                    };
                    if let Some(reason) =
                        run(worker, &queue, &rules, calls, &preparing, &send).await
                    {
                        log_warn!("a worker was replaced: {reason}");
                    }
                }
            }));
        }
        Ok(Self {
            queue,
            rules,
            tasks,
            running,
        })
    }

    /// Waits a moment if all workers are just being replaced.
    pub async fn is_ready(&self) -> bool {
        let mut running = self.running.clone();
        let some = running.wait_for(|count| *count > 0);
        matches!(tokio::time::timeout(REPLACE_TIME, some).await, Ok(Ok(_)))
    }

    /// Waits for a runtime until `until`, and then for the result.
    pub async fn call(
        &self,
        endpoint: u32,
        Passed { input, caller }: Passed,
        terms: Terms,
        permit: Option<Permit>,
        until: Instant,
    ) -> std::result::Result<Reply, Refused> {
        let (reply, answer) = oneshot::channel();
        let (started, starting) = oneshot::channel();
        let call = Call {
            endpoint,
            input,
            time: terms.time,
            memory: terms.memory,
            reuse: terms.reuse,
            requests: terms.requests,
            values: self.rules.values.get(caller.as_ref()),
        };
        let job = Job {
            call,
            started,
            reply,
            permit,
            writing: request::writing(),
        };
        let asked = Instant::now();
        let place = self.queue.push(job, terms.reuse.then_some(endpoint));
        let place = place.ok_or(Refused::Busy)?;
        let started = tokio::time::timeout_at(until.into(), starting).await;
        request::note(|facts| facts.queued += asked.elapsed());
        match started {
            Ok(Ok(())) => {}
            // It was handed to a worker that ended in the same moment.
            Ok(Err(_)) => return Err(Refused::Stopped),
            Err(_) => return Err(Refused::Busy),
        }
        drop(place);
        answer.await.map_err(|_| Refused::Stopped)
    }
}

async fn keep_spare(starter: Starter, first: Worker, spares: mpsc::Sender<Worker>) {
    let mut ready = Some(first);
    let mut pause = Duration::from_millis(100);
    while let Ok(place) = spares.reserve().await {
        let worker = match ready.take() {
            Some(worker) => Ok(worker),
            None => starter.start().await,
        };
        match worker {
            Ok(worker) => {
                place.send(worker);
                pause = Duration::from_millis(100);
            }
            Err(error) => {
                log_error!("a worker did not start: {error}");
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(10));
            }
        }
    }
}

/// One call, with everything its handler asks for meanwhile.
async fn exchange(
    worker: &mut Connection,
    call: Call,
    rules: &Rules,
    writing: Option<Writing>,
) -> std::result::Result<Reply, &'static str> {
    let failed = |_| "its connection failed";
    let caller = Caller {
        handler: call.endpoint as usize,
        until: Instant::now() + call.time + GRACE,
        transaction: Arc::default(),
        writing,
    };
    let answer = rules.answer.as_ref().filter(|_| !call.requests.is_none());
    worker.send(&ToWorker::Call(call)).await.map_err(failed)?;
    let mut requests = JoinSet::new();
    loop {
        tokio::select! {
            message = worker.receive() => match (message.map_err(failed)?, answer) {
                (FromWorker::Reply(reply), _) => return Ok(reply),
                (FromWorker::Request(id, text), Some(answer)) if requests.len() < MAX_REQUESTS => {
                    let answer = answer(caller.clone(), text.get().into());
                    requests.spawn(async move { (id, answer.await) });
                }
                _ => return Err("it sent something unexpected"),
            },
            Some(answer) = requests.join_next() => {
                let (id, Given { json, room }) = answer.map_err(|_| "a request failed")?;
                worker.send(&ToWorker::Answer(id, json)).await.map_err(failed)?;
                drop(room);
            }
        }
    }
}

enum End {
    /// It has done its share and can go.
    Retired,
    /// Its client learns of it when the sender is dropped. This must wait until the
    /// worker takes no more calls, or the client's next one could end up there too.
    Broken(&'static str, oneshot::Sender<Reply>),
}

/// Returns when the worker is gone, with the reason if it was not planned.
async fn run(
    mut worker: Worker,
    queue: &Arc<Queue<Job>>,
    rules: &Rules,
    most: u64,
    preparing: &Preparing,
    running: &watch::Sender<usize>,
) -> Option<String> {
    let calls = Arc::new(AtomicU64::new(0));
    let until = Instant::now() + MAX_AGE;
    let mut slots = JoinSet::new();
    for socket in std::mem::take(&mut worker.sockets) {
        let (queue, rules, calls) = (queue.clone(), rules.clone(), calls.clone());
        let preparing = preparing.clone();
        slots.spawn(serve(socket, queue, rules, calls, most, until, preparing));
    }
    running.send_modify(|count| *count += 1);
    let mut unanswered = None;
    let reason = loop {
        break tokio::select! {
            biased;
            slot = slots.join_next() => match slot {
                // Every slot has finished its last call.
                None => None,
                Some(Ok(End::Retired)) => continue,
                Some(Ok(End::Broken(reason, reply))) => {
                    unanswered = Some(reply);
                    Some(reason.to_string())
                }
                Some(Err(error)) => Some(error.to_string()),
            },
            status = worker.child.wait() => {
                Some(status.map_or_else(|e| e.to_string(), |status| format!("it ended with {status}")))
            }
        };
    };
    running.send_modify(|count| *count -= 1);
    // Fails its unfinished calls, and takes no new ones.
    slots.shutdown().await;
    drop(unanswered);
    // Also waits until it is gone.
    let _ = worker.child.kill().await;
    let reason = reason?;
    #[cfg(target_os = "linux")]
    if worker
        .group
        .as_ref()
        .is_some_and(|group| group.ran_out_of_memory())
    {
        return Some("it ran out of memory".into());
    }
    match last_words(&mut worker.child).await {
        words if words.is_empty() => Some(reason),
        words => Some(format!("{reason}\n    {words}")),
    }
}

async fn prepare(worker: &mut Connection) -> std::result::Result<(), &'static str> {
    let ready = async {
        worker.send(&ToWorker::Prepare).await.ok()?;
        matches!(worker.receive().await, Ok(FromWorker::Ready)).then_some(())
    };
    let ready = tokio::time::timeout(START_TIME, ready).await;
    ready.ok().flatten().ok_or("it made no fresh runtime")
}

/// Feeds one runtime, one call at a time.
async fn serve(
    mut socket: Connection,
    queue: Arc<Queue<Job>>,
    rules: Rules,
    calls: Arc<AtomicU64>,
    most: u64,
    until: Instant,
    preparing: Preparing,
) -> End {
    let mut kept = None;
    let mut is_ready = true;
    while calls.load(Ordering::Relaxed) < most {
        if !is_ready {
            let _turn = preparing.acquire().await.expect("is never closed");
            if let Err(reason) = prepare(&mut socket).await {
                // No call is lost.
                return End::Broken(reason, oneshot::channel().0);
            }
            is_ready = true;
        }
        let Some(job) = queue.pull(kept, until).await else {
            return End::Retired;
        };
        let Job {
            call,
            started,
            reply,
            permit: _permit,
            writing,
        } = job;
        // The client may have left while this was waiting.
        if reply.is_closed() || started.send(()).is_err() {
            continue;
        }
        calls.fetch_add(1, Ordering::Relaxed);
        let (endpoint, time) = (call.endpoint, call.time);
        let exchange = exchange(&mut socket, call, &rules, writing);
        match tokio::time::timeout(time + GRACE, exchange).await {
            Ok(Ok(answer)) => {
                // If this is a lie, the next call only takes a little longer.
                kept = answer.kept.then_some(endpoint);
                is_ready = answer.kept;
                let _ = reply.send(answer);
            }
            Ok(Err(reason)) => return End::Broken(reason, reply),
            Err(_) => return End::Broken("a call could not be stopped in time", reply),
        }
    }
    End::Retired
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::AsyncWriteExt;
    use tokio::net::UnixStream;

    use super::*;

    /// How a call ends if the worker, taken over by an attacker, sends this.
    async fn end(bytes: &[u8]) -> (&'static str, bool) {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let queue = Arc::new(Queue::new(1));
        let (started, _starting) = oneshot::channel();
        let (reply, answer) = oneshot::channel();
        let call = Call {
            endpoint: 0,
            input: RawValue::NULL.to_owned(),
            time: Duration::from_secs(5),
            memory: 64 << 20,
            reuse: false,
            requests: Requests::default(),
            values: Box::default(),
        };
        let job = Job {
            call,
            started,
            reply,
            permit: None,
            writing: None,
        };
        let _place = queue.push(job, None).unwrap();
        let until = Instant::now() + MAX_AGE;
        let serving = serve(
            Connection::new(ours),
            queue.clone(),
            Rules::default(),
            Arc::default(),
            1,
            until,
            Arc::new(Semaphore::new(1)),
        );
        // The worker may be cut off before it has sent everything.
        let (end, _) = tokio::join!(serving, theirs.write_all(bytes));
        let reason = match end {
            End::Retired => "retired",
            End::Broken(reason, reply) => {
                drop(reply);
                reason
            }
        };
        (reason, answer.await.is_ok())
    }

    fn frame(text: &str) -> Vec<u8> {
        let mut frame = (text.len() as u32).to_be_bytes().to_vec();
        frame.extend(text.as_bytes());
        frame
    }

    #[tokio::test]
    async fn a_worker_that_breaks_the_protocol_is_given_up() {
        let reply = |outcome| json!({ "Reply": { "outcome": outcome, "logs": [], "logs_dropped": 0, "memory": 0, "kept": false } });
        let good = frame(&reply(json!({ "Done": [1] })).to_string());
        assert_eq!(end(&good).await, ("retired", true));

        let broken = ("its connection failed", false);
        assert_eq!(end(&[0xff; 64]).await, broken);
        assert_eq!(end(&frame("")).await, broken);
        assert_eq!(end(&frame("{")).await, broken);
        assert_eq!(
            end(&frame(&reply(json!("Other")).to_string())).await,
            broken
        );
        // Not JSON, though it would reach the client as JSON.
        let text =
            r#"{"Reply":{"outcome":{"Done":<script>},"logs":[],"logs_dropped":0,"kept":false}}"#;
        assert_eq!(end(&frame(text)).await, broken);
        assert_eq!(end(&frame(&"[".repeat(1_000_000))).await, broken);
        let unexpected = ("it sent something unexpected", false);
        assert_eq!(end(&frame("\"Ready\"")).await, unexpected);
        // Only if the app may ask for something.
        assert_eq!(end(&frame(r#"{"Request":[0,{}]}"#)).await, unexpected);
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_worker_is_given_up() {
        let silent = ("a call could not be stopped in time", false);
        assert_eq!(end(&[]).await, silent);
        assert_eq!(end(&[0, 0, 0, 9, b'{']).await, silent);
    }

    #[tokio::test(start_paused = true)]
    async fn calls_wait_for_a_fresh_runtime() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut worker = Connection::new(theirs);
        let queue = Arc::new(Queue::new(2));
        let preparing = Arc::new(Semaphore::new(1));
        let until = Instant::now() + MAX_AGE;
        let serving = tokio::spawn(serve(
            Connection::new(ours),
            queue.clone(),
            Rules::default(),
            Arc::default(),
            10,
            until,
            preparing.clone(),
        ));
        let job = || {
            let (started, starting) = oneshot::channel();
            let (reply, answer) = oneshot::channel();
            let call = Call {
                endpoint: 0,
                input: RawValue::NULL.to_owned(),
                time: Duration::from_secs(5),
                memory: 64 << 20,
                reuse: false,
                requests: Requests::default(),
                values: Box::default(),
            };
            let permit = None;
            let job = Job {
                call,
                started,
                reply,
                permit,
                writing: None,
            };
            (job, starting, answer)
        };
        let (first, _first, answer) = job();
        let (second, mut starting, _second) = job();
        // Others are making theirs.
        let turn = preparing.clone().acquire_owned().await.unwrap();
        let _places = [queue.push(first, None), queue.push(second, None)];
        assert!(matches!(worker.receive().await, Ok(ToWorker::Call(_))));
        let reply = Reply {
            outcome: crate::wire::Outcome::Done(RawValue::NULL.to_owned()),
            logs: Vec::new(),
            logs_dropped: 0,
            tracked: Vec::new(),
            memory: 0,
            kept: false,
        };
        worker.send(&FromWorker::Reply(reply)).await.unwrap();
        assert!(answer.await.is_ok());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(starting.try_recv().is_err());
        drop(turn);
        assert!(matches!(worker.receive().await, Ok(ToWorker::Prepare)));
        assert!(starting.try_recv().is_err());
        assert_eq!(preparing.available_permits(), 0);
        // It never does, so it is given up, and the call goes to another worker.
        let end = serving.await.unwrap();
        assert!(matches!(end, End::Broken("it made no fresh runtime", _)));
        assert!(queue.pull(None, until).await.is_some());
        assert_eq!(preparing.available_permits(), 1);
    }
}
