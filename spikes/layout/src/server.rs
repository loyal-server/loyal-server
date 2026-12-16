//! HTTP in front, and either runtime threads or worker processes behind.

use std::collections::HashMap;
use std::convert::Infallible;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited as BodyLimit};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use spike_limits::{Failure, Limits};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::wire::{Kind, Wire};
use crate::{Options, db, runner};

/// How long past its time limit a worker may take before it is killed.
const GRACE: Duration = Duration::from_millis(250);
const MAX_BODY: usize = 1024 * 1024;
const MAX_QUEUE: usize = 4096;

pub struct Job {
    pub input: String,
    pub reply: oneshot::Sender<Outcome>,
}

pub enum Outcome {
    Done(String),
    Failed(String),
}

impl From<Result<String, Failure>> for Outcome {
    fn from(result: Result<String, Failure>) -> Self {
        match result {
            Ok(text) => Self::Done(text),
            Err(Failure::App(error)) => Self::Failed(error),
            Err(limit) => Self::Failed(format!("stopped: {limit:?}")),
        }
    }
}

pub async fn serve(options: Options, snapshot_file: String) {
    let (send, jobs) = async_channel::bounded(MAX_QUEUE);
    if options.apart {
        start_workers(options.clone(), snapshot_file, jobs);
    } else {
        let snapshot: &'static [u8] = Box::leak(std::fs::read(snapshot_file).unwrap().into());
        for _ in 0..options.workers * options.runtimes {
            let (options, jobs) = (options.clone(), jobs.clone());
            std::thread::spawn(move || runner::run_in_thread(options, snapshot, jobs));
        }
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", options.port))
        .await
        .unwrap();
    println!("ready");
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = stream.set_nodelay(true);
        let send = send.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |request| handle(request, send.clone()));
            let io = hyper_util::rt::TokioIo::new(stream);
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .await;
        });
    }
}

async fn handle(
    request: Request<Incoming>,
    jobs: async_channel::Sender<Job>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let answer = |status, text: String| {
        Ok(Response::builder()
            .status(status)
            .body(Full::new(Bytes::from(text)))
            .unwrap())
    };
    let (parts, body) = request.into_parts();
    let Ok(body) = BodyLimit::new(body, MAX_BODY).collect().await else {
        return answer(StatusCode::PAYLOAD_TOO_LARGE, "body too large".into());
    };
    let body = body.to_bytes();
    let body = if body.is_empty() {
        "null".into()
    } else {
        String::from_utf8_lossy(&body)
    };
    if serde_json::from_str::<&serde_json::value::RawValue>(&body).is_err() {
        return answer(StatusCode::BAD_REQUEST, "body is not JSON".into());
    }
    let route = serde_json::Value::from(parts.uri.path().trim_start_matches('/'));
    let input = format!("{{\"route\":{route},\"body\":{body}}}");
    let (reply, outcome) = oneshot::channel();
    if jobs.try_send(Job { input, reply }).is_err() {
        return answer(StatusCode::SERVICE_UNAVAILABLE, "too busy".into());
    }
    match outcome.await {
        Ok(Outcome::Done(text)) => answer(StatusCode::OK, text),
        Ok(Outcome::Failed(text)) => answer(StatusCode::INTERNAL_SERVER_ERROR, text),
        Err(_) => answer(StatusCode::SERVICE_UNAVAILABLE, "worker stopped".into()),
    }
}

/// A started worker whose runtimes have all loaded.
struct Worker {
    child: tokio::process::Child,
    sockets: Vec<UnixStream>,
    #[cfg(target_os = "linux")]
    group: Option<spike_sandbox::cgroup::Group>,
}

/// Keeps `workers` busy and `spares` loaded and waiting.
fn start_workers(options: Options, snapshot_file: String, jobs: async_channel::Receiver<Job>) {
    let (send, mut spares) = mpsc::channel(options.spares.max(1));
    {
        let options = options.clone();
        tokio::spawn(async move {
            loop {
                // With no spares, start one only when somebody needs it.
                let slot = send.reserve().await.unwrap();
                match spawn_worker(&options, &snapshot_file).await {
                    Ok(worker) => slot.send(worker),
                    Err(error) => {
                        eprintln!("worker did not start: {error}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
        });
    }
    let (freed, mut free) = mpsc::unbounded_channel();
    for _ in 0..options.workers {
        freed.send(None).unwrap();
    }
    tokio::spawn(async move {
        while let Some(died) = free.recv().await {
            let worker: Worker = spares.recv().await.unwrap();
            if let Some(died) = died {
                let gap: Duration = Instant::now().duration_since(died);
                eprintln!("worker replaced after {gap:.1?}");
            }
            tokio::spawn(run_worker(
                worker,
                options.clone(),
                jobs.clone(),
                freed.clone(),
            ));
        }
    });
}

/// Set at startup, so that a machine without cgroups fails then and not later.
#[cfg(target_os = "linux")]
pub static CGROUP: std::sync::OnceLock<spike_sandbox::cgroup::Parent> = std::sync::OnceLock::new();

async fn spawn_worker(options: &Options, snapshot_file: &str) -> std::io::Result<Worker> {
    let start = Instant::now();
    let mut ours = Vec::new();
    let mut theirs = Vec::new();
    for _ in 0..options.runtimes {
        let (a, b) = UnixStream::pair()?;
        ours.push(a);
        theirs.push(b);
    }
    let fds: Vec<i32> = theirs.iter().map(|stream| stream.as_raw_fd()).collect();
    let list = fds.iter().map(i32::to_string).collect::<Vec<_>>().join(",");
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command
        .args(["worker", snapshot_file, &list])
        .args(options.runner_args())
        // The worker gets no secrets from our environment.
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);
    // SAFETY: only calls `fcntl`, which is safe between fork and exec.
    unsafe {
        command.pre_exec(move || {
            for fd in &fds {
                if libc::fcntl(*fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    #[cfg(target_os = "linux")]
    let group = options
        .memory
        .map(|mb| CGROUP.get().unwrap().group(mb * 1024 * 1024))
        .transpose()?;
    #[cfg(target_os = "linux")]
    {
        let entrance = group.as_ref().map(|group| group.entrance()).transpose()?;
        // SAFETY: as above.
        unsafe {
            command.pre_exec(move || {
                // Die with the server, even while stuck in code that never
                // notices its socket closing. Tied to the thread that spawned
                // us, so this must not run on a short-lived one.
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some(entrance) = &entrance
                    && libc::write(entrance.as_raw_fd(), b"0".as_ptr().cast(), 1) != 1
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let child = command.spawn()?;
    drop(theirs);
    let mut sockets = Vec::new();
    for stream in ours {
        let copy = stream.try_clone()?;
        let frame = tokio::task::spawn_blocking(move || read_ready(copy)).await??;
        assert_eq!(frame, Kind::Ready as u8);
        sockets.push(stream);
    }
    eprintln!("worker started in {:.1?}", start.elapsed());
    Ok(Worker {
        child,
        sockets,
        #[cfg(target_os = "linux")]
        group,
    })
}

/// The first frame is always an empty `Ready`, so its size is known.
fn read_ready(mut stream: UnixStream) -> std::io::Result<u8> {
    let mut frame = [0; 13];
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    std::io::Read::read_exact(&mut stream, &mut frame)?;
    Ok(frame[4])
}

async fn run_worker(
    mut worker: Worker,
    options: Options,
    jobs: async_channel::Receiver<Job>,
    freed: mpsc::UnboundedSender<Option<Instant>>,
) {
    let stuck = Arc::new(Notify::new());
    let mut slots = tokio::task::JoinSet::new();
    for socket in worker.sockets {
        let (jobs, stuck, overlap) = (jobs.clone(), stuck.clone(), options.overlap);
        // `Wire` is not `Send`, so each slot stays on one small thread pool task.
        slots.spawn(SendFuture(run_slot(socket, jobs, overlap, stuck)));
    }
    tokio::select! {
        _ = worker.child.wait() => {}
        _ = stuck.notified() => { let _ = worker.child.kill().await; }
    }
    #[cfg(target_os = "linux")]
    if worker
        .group
        .as_ref()
        .is_some_and(|group| group.ran_out_of_memory())
    {
        eprintln!("worker ran out of memory");
    }
    let died = Instant::now();
    let _ = freed.send(Some(died));
    // Dropping the slots fails their unfinished calls with 503.
    slots.shutdown().await;
}

/// SAFETY: `Wire` uses `RefCell`, but each one belongs to a single future, no
/// borrow is held across an await, and a future runs on one thread at a time.
struct SendFuture<F>(F);
unsafe impl<F> Send for SendFuture<F> {}
impl<F: Future> Future for SendFuture<F> {
    type Output = F::Output;
    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context,
    ) -> std::task::Poll<F::Output> {
        unsafe { self.map_unchecked_mut(|this| &mut this.0) }.poll(cx)
    }
}

/// Feeds one runtime and answers its database requests.
async fn run_slot(
    socket: UnixStream,
    jobs: async_channel::Receiver<Job>,
    overlap: usize,
    stuck: Arc<Notify>,
) {
    let wire = Wire::new(socket).unwrap();
    let limit = Limits::default().time + GRACE;
    let mut running: HashMap<u64, (oneshot::Sender<Outcome>, Instant)> = HashMap::new();
    let mut next = 0;
    loop {
        let oldest = running.values().map(|(_, started)| *started).min();
        let deadline = oldest.map_or_else(
            || Instant::now() + Duration::from_secs(3600),
            |start| start + limit,
        );
        tokio::select! {
            job = jobs.recv(), if running.len() < overlap => {
                let Ok(Job { input, reply }) = job else { return };
                next += 1;
                running.insert(next, (reply, Instant::now()));
                if wire.send(Kind::Call, next, &input).is_err() { return; }
            }
            frame = wire.recv() => {
                let Ok(frame) = frame else { return };
                let outcome = match frame.kind {
                    Kind::Query => {
                        let sent = match db::run(&frame.text) {
                            Ok(rows) => wire.send(Kind::Rows, frame.id, &rows),
                            Err(error) => wire.send(Kind::QueryFailed, frame.id, &error),
                        };
                        if sent.is_err() { return; }
                        continue;
                    }
                    Kind::Done => Outcome::Done(frame.text),
                    Kind::Failed => Outcome::Failed(frame.text),
                    // A worker that breaks the protocol is not worth keeping.
                    _ => { stuck.notify_one(); return; }
                };
                if let Some((reply, _)) = running.remove(&frame.id) {
                    let _ = reply.send(outcome);
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                stuck.notify_one();
                return;
            }
        }
    }
}
