//! The processes that run app code. They take what they were given, lock
//! themselves down, and only then start V8.

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;

use engine::{Failure, Limits, Runtime};
use serde_json::value::RawValue;

use crate::Result;
use crate::wire::{self, Call, FromWorker, LoadResult, MAX_OUTPUT, Outcome, Reply};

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

fn serve(snapshot: &'static [u8], mut socket: UnixStream) -> Result<()> {
    let start = || {
        Runtime::start(snapshot, Limits::default())
            .map_err(|failure| format!("cannot start the app: {failure:?}"))
    };
    event_loop()?.block_on(async {
        let mut runtime = start()?;
        let gone = |error: std::io::Error| format!("the server is gone: {error}");
        wire::send_now(&mut socket, &FromWorker::Ready).map_err(gone)?;
        // The socket closes when the server retires this worker.
        while let Ok(call) = wire::receive_now::<Call>(&mut socket) {
            let (result, logs) = runtime.call(call.endpoint, call.input.get()).await;
            let reply = FromWorker::Reply(Reply {
                outcome: outcome(result),
                logs: logs.lines,
                logs_dropped: logs.dropped,
            });
            wire::send_now(&mut socket, &reply).map_err(gone)?;
            // Started after answering, so that nobody waits for it.
            runtime = start()?;
        }
        Ok(())
    })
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
        Err(Failure::Time) => Outcome::Time,
        Err(Failure::Memory) => Outcome::Memory,
    }
}
