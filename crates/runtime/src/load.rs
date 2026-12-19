//! Loading an app in a process of its own, when the server starts.

use std::fs::File;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::time::Duration;

use app_bundle::{Bundle, SERVER};
use sandbox::Handover;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

use crate::Result;
use crate::positions::Positions;
use crate::text::printable;
use crate::wire::{self, LoadResult};

/// Top-level code can contain anything, including an endless loop.
const LOAD_TIME: Duration = Duration::from_secs(20);
const MAX_SNAPSHOT: u64 = 512 * 1024 * 1024;

pub struct Loaded {
    /// What the module declares, as JSON. Must be checked, since app code made it.
    pub description: String,
    /// The loaded app as a V8 snapshot, in a file without a name.
    pub snapshot: File,
}

/// A file that exists only as long as something has it open.
fn nameless(bytes: &[u8]) -> std::io::Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    Ok(file)
}

/// Both ends of a connection to a new process.
pub fn pair() -> std::io::Result<(tokio::net::UnixStream, UnixStream)> {
    let (ours, theirs) = UnixStream::pair()?;
    ours.set_nonblocking(true)?;
    Ok((tokio::net::UnixStream::from_std(ours)?, theirs))
}

pub fn spawn(command: &str, handover: Handover) -> std::io::Result<Child> {
    let command = sandbox::command(&[command], handover)?;
    Command::from(command)
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
}

/// The last thing a process wrote before it ended, such as a crash report. App
/// code that has escaped V8 could write here, so only a little is kept.
pub async fn last_words(child: &mut Child) -> String {
    const MOST: usize = 4 * 1024;
    let Some(mut stderr) = child.stderr.take() else {
        return String::new();
    };
    let (mut kept, mut buffer) = (Vec::new(), vec![0; MOST]);
    while let Ok(length @ 1..) = stderr.read(&mut buffer).await {
        kept.extend(&buffer[..length]);
        kept.drain(..kept.len().saturating_sub(MOST));
    }
    printable(&String::from_utf8_lossy(&kept))
}

/// Starts a worker with the sandbox, which tries what the sandbox must refuse.
/// Errs with what it was allowed to do, or why it could not lock down.
pub async fn probe() -> Result<()> {
    let failed = |error: std::io::Error| format!("cannot start a worker: {error}");
    let (mut socket, theirs) = pair().map_err(failed)?;
    let handover = Handover {
        files: vec![nameless(b"").map_err(failed)?],
        sockets: vec![theirs],
        #[cfg(target_os = "linux")]
        group: None,
    };
    let mut child = spawn("probe", handover).map_err(failed)?;
    let answer = wire::receive::<Vec<String>>(&mut socket);
    match tokio::time::timeout(Duration::from_secs(10), answer).await {
        Ok(Ok(allowed)) if allowed.is_empty() => Ok(()),
        Ok(Ok(allowed)) => Err(format!(
            "it does not work here: a worker could {}",
            allowed.join(", ")
        )),
        Ok(Err(_)) => {
            let words = tokio::time::timeout(Duration::from_secs(1), last_words(&mut child)).await;
            Err(match words.unwrap_or_default() {
                words if words.is_empty() => "a worker crashed as it locked itself down".into(),
                words => words,
            })
        }
        Err(_) => Err("a worker did not answer within 10 seconds".into()),
    }
}

pub async fn load(bundle: &Bundle) -> Result<Loaded> {
    let code = bundle.get(SERVER).map_err(|error| error.to_string())?;
    let code = code.ok_or("the bundle has no server code")?;
    let failed = |error: std::io::Error| format!("cannot load the app: {error}");

    let (mut socket, theirs) = pair().map_err(failed)?;
    let handover = Handover {
        files: vec![nameless(&code).map_err(failed)?],
        sockets: vec![theirs],
        #[cfg(target_os = "linux")]
        group: None,
    };
    let mut child = spawn("load", handover).map_err(failed)?;
    let reading = async {
        let result: LoadResult = wire::receive(&mut socket).await?;
        let mut snapshot = Vec::new();
        (&mut socket)
            .take(MAX_SNAPSHOT + 1)
            .read_to_end(&mut snapshot)
            .await?;
        std::io::Result::Ok((result, snapshot))
    };
    let (result, snapshot) = match tokio::time::timeout(LOAD_TIME, reading).await {
        Ok(Ok(read)) => read,
        Ok(Err(_)) => {
            // It ended early. Its socket is closed, so this does not wait long.
            let words = tokio::time::timeout(Duration::from_secs(1), last_words(&mut child)).await;
            return Err(match words.unwrap_or_default() {
                words if words.is_empty() => "the app crashed while loading".into(),
                words => format!("the app did not load: {words}"),
            });
        }
        Err(_) => {
            let seconds = LOAD_TIME.as_secs();
            return Err(format!(
                "the app did not load within {seconds} seconds. Does code outside a handler wait or loop forever?"
            ));
        }
    };
    let description = result.map_err(|error| {
        let error = Positions::new(bundle).translate(&error);
        format!("the app did not load: {}", printable(&error))
    })?;
    if snapshot.is_empty() || snapshot.len() as u64 > MAX_SNAPSHOT {
        return Err("the app did not load completely, or is too large".into());
    }
    Ok(Loaded {
        description,
        snapshot: nameless(&snapshot).map_err(failed)?,
    })
}
