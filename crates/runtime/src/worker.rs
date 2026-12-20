//! The processes that run app code. They take what they were given, lock
//! themselves down, and only then start V8.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use engine::{Allow, Failure, Limits, Runtime};
use serde_json::value::RawValue;
use tokio::sync::mpsc;

use crate::Result;
use crate::wire::{
    self, Call, Connection, FromWorker, LoadResult, MAX_OUTPUT, Outcome, Reply, Requests, ToWorker,
};

/// Reads the one file this process was given, then closes it. Other workers
/// share the file, so this must not move its position.
fn read(file: File) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0; file.metadata()?.len() as usize];
    file.read_exact_at(&mut bytes, 0)?;
    Ok(bytes)
}

/// After this, the process can reach nothing but its sockets.
fn prepare(given: &str) -> Result<(Vec<u8>, Vec<UnixStream>)> {
    let not_by_hand = "the server starts this command itself";
    let (mut files, sockets) = sandbox::received(given, 1).ok_or(not_by_hand)?;
    let file = files.pop().ok_or(not_by_hand)?;
    let bytes = read(file).map_err(|error| format!("cannot read the app: {error}"))?;
    engine::use_system_randomness();
    engine::ask_the_kernel_first();
    // Tokio opens one pair of sockets the first time it is used. New sockets are
    // refused after this.
    drop(event_loop()?);
    sandbox::lock_down()?;
    sandbox::exit_with_server();
    Ok((bytes, sockets))
}

fn event_loop() -> Result<tokio::runtime::Runtime> {
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    tokio.map_err(|error| format!("cannot start an event loop: {error}"))
}

/// Runs the app's top-level code once, and sends back the result.
pub fn load(given: &str) -> Result<()> {
    let (code, mut sockets) = prepare(given)?;
    let mut socket = sockets.pop().ok_or("no socket")?;
    let code = String::from_utf8(code).map_err(|_| "the app is not valid text")?;
    let (result, snapshot): (LoadResult, _) = match engine::make_snapshot(code) {
        Ok(loaded) => (Ok(loaded.description), loaded.snapshot),
        Err(error) => (Err(error.to_string()), Box::default()),
    };
    wire::send_now(&mut socket, &result)
        .and_then(|()| socket.write_all(&snapshot))
        .map_err(|error| format!("the server is gone: {error}"))
}

/// Locks down as every worker does, then tries what the sandbox must refuse,
/// and sends back what it was not refused. For `check`.
pub fn probe(given: &str) -> Result<()> {
    let (_, mut sockets) = prepare(given)?;
    let mut socket = sockets.pop().ok_or("no socket")?;
    let allowed = not_refused(&std::env::temp_dir());
    wire::send_now(&mut socket, &allowed).map_err(|error| format!("the server is gone: {error}"))
}

/// What app code must not do, and this process did. `folder` is written to.
fn not_refused(folder: &std::path::Path) -> Vec<&'static str> {
    let mut allowed = Vec::new();
    let mut tried = |what, worked: bool| {
        if worked {
            allowed.push(what);
        }
    };
    tried("read a file", std::fs::read("/etc/hosts").is_ok());
    tried("list a folder", std::fs::read_dir("/").is_ok());
    let file = folder.join("loyal-server-probe");
    tried("write a file", std::fs::write(file, b"").is_ok());
    let listener = std::net::TcpListener::bind("127.0.0.1:0");
    tried("listen on the network", listener.is_ok());
    let socket = std::net::UdpSocket::bind("127.0.0.1:0");
    tried("send on the network", socket.is_ok());
    let program = std::process::Command::new("/bin/sh")
        .args(["-c", "true"])
        .status();
    tried("start a program", program.is_ok());
    allowed
}

/// Runs endpoints, one call at a time on each socket.
pub fn work(given: &str) -> Result<()> {
    let (snapshot, sockets) = prepare(given)?;
    let snapshot: &'static [u8] = Box::leak(snapshot.into());
    std::thread::scope(|scope| {
        for socket in sockets {
            scope.spawn(move || {
                if let Err(error) = serve(snapshot, socket) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            });
        }
    });
    Ok(())
}

/// How many calls a kept runtime gets, so that what it collects cannot grow
/// without end.
const MAX_REUSE: u32 = 1000;

/// A runtime that waits for a call.
struct Ready {
    runtime: Runtime,
    memory: usize,
    /// The endpoint that it was kept for, and how many calls it has had.
    kept: Option<(u32, u32)>,
}

impl Ready {
    fn start(snapshot: &'static [u8], memory: usize) -> Result<Self> {
        let limits = Limits {
            heap: memory,
            buffers: memory,
            ..Limits::default()
        };
        let runtime = Runtime::start(snapshot, limits);
        Ok(Self {
            runtime: runtime.map_err(|failure| format!("cannot start the app: {failure:?}"))?,
            memory,
            kept: None,
        })
    }

    fn fits(&self, call: &Call) -> bool {
        let is_own = |(endpoint, _)| call.reuse && endpoint == call.endpoint;
        self.memory == call.memory && self.kept.is_none_or(is_own)
    }
}

fn serve(snapshot: &'static [u8], socket: UnixStream) -> Result<()> {
    let start = || Ready::start(snapshot, Limits::default().heap);
    event_loop()?.block_on(async {
        let gone = |error: std::io::Error| format!("the server is gone: {error}");
        socket.set_nonblocking(true).map_err(gone)?;
        let socket = tokio::net::UnixStream::from_std(socket).map_err(gone)?;
        let mut server = Connection::new(socket);
        let mut ready = Some(start()?);
        server.send(&FromWorker::Ready).await.map_err(gone)?;
        // The socket closes when the server retires this worker.
        while let Ok(message) = server.receive().await {
            let call = match message {
                ToWorker::Call(call) => call,
                // To a request whose call did not wait for it.
                ToWorker::Answer(..) => continue,
                ToWorker::Prepare => {
                    if ready.is_none() {
                        ready = Some(start()?);
                    }
                    server.send(&FromWorker::Ready).await.map_err(gone)?;
                    continue;
                }
            };
            let begun = Instant::now();
            let fitting = ready.take().filter(|ready| ready.fits(&call));
            // A thread can have only one at a time, and the other is gone now.
            let fitting = match fitting {
                Some(fitting) => fitting,
                None => Ready::start(snapshot, call.memory)?,
            };
            let (reply, kept) = run(fitting, call, begun, &mut server).await.map_err(gone)?;
            server.send(&FromWorker::Reply(reply)).await.map_err(gone)?;
            ready = kept;
        }
        Ok(())
    })
}

/// Passes on the handler's requests while it runs.
async fn run(
    ready: Ready,
    call: Call,
    begun: Instant,
    server: &mut Connection,
) -> std::io::Result<(Reply, Option<Ready>)> {
    let mut runtime = ready.runtime;
    runtime = runtime.with_time(call.time.saturating_sub(begun.elapsed()));
    let calls = ready.kept.map_or(0, |(_, calls)| calls) + 1;
    let keep = call.reuse && calls < MAX_REUSE;
    let (send, mut requests) = mpsc::unbounded_channel();
    runtime = runtime.with_values(call.values.get());
    if !call.requests.is_none() {
        let Requests { fetch, db, any } = call.requests;
        runtime = runtime.with_requests(Allow { fetch, db, any }, send);
    }
    let mut running = pin!(async {
        if keep {
            return runtime.call_and_keep(call.endpoint, call.input.get()).await;
        }
        let (result, logs) = runtime.call(call.endpoint, call.input.get()).await;
        (result, logs, None)
    });
    // Numbers are not used again, since an answer can come too late.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut waiting = HashMap::new();
    let (result, logs, runtime) = loop {
        tokio::select! {
            biased;
            result = &mut running => break result,
            Some(request) = requests.recv() => {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                waiting.insert(id, request.answer);
                let text = RawValue::from_string(request.text)?;
                server.send(&FromWorker::Request(id, text)).await?;
            }
            message = server.receive(), if !waiting.is_empty() => {
                let ToWorker::Answer(id, answer) = message? else {
                    return Err(std::io::Error::other("a second call"));
                };
                if let Some(waiting) = waiting.remove(&id) {
                    let _ = waiting.send(answer.get().into());
                }
            }
        }
    };
    let reply = Reply {
        outcome: outcome(result),
        logs: logs
            .lines
            .into_iter()
            .map(|line| (line.level, line.text))
            .collect(),
        logs_dropped: logs.dropped,
        tracked: logs.tracked,
        memory: logs.memory as u64,
        kept: runtime.is_some(),
    };
    let kept = runtime.map(|runtime| Ready {
        runtime,
        memory: ready.memory,
        kept: Some((call.endpoint, calls)),
    });
    Ok((reply, kept))
}

fn outcome(result: std::result::Result<String, Failure>) -> Outcome {
    match result {
        Ok(output) if output.len() > MAX_OUTPUT => {
            Outcome::Failed(format!("the result is larger than {} MB", MAX_OUTPUT >> 20))
        }
        Ok(output) => match RawValue::from_string(output) {
            Ok(output) => Outcome::Done(output),
            Err(error) => Outcome::Failed(format!("the result is not valid JSON: {error}")),
        },
        Err(Failure::App(error)) => Outcome::Failed(error.to_string()),
        Err(Failure::Declared(code)) => Outcome::Declared(code),
        Err(Failure::Time) => Outcome::Time,
        Err(Failure::Memory) => Outcome::Memory,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the sandbox each try works, so each one shows when the sandbox
    /// lets it through. `check` runs them in a worker that is locked down.
    #[test]
    fn every_try_works_without_the_sandbox() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(
            not_refused(folder.path()),
            [
                "read a file",
                "list a folder",
                "write a file",
                "listen on the network",
                "send on the network",
                "start a program",
            ]
        );
    }
}
