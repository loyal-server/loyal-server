//! Stores requests and log lines in `telemetry.db`, from a thread of its own. A
//! request never waits for it: when too much waits, or the disk is full,
//! entries are dropped and counted.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use app_data::Folder;
use app_data::telemetry::{NewLine, Request, Telemetry};

use crate::Result;
use crate::log::{Level, log_warn};
use crate::request::{RequestId, milliseconds};

pub const TELEMETRY_DAYS: &str = "TELEMETRY_DAYS";
pub const TELEMETRY_MB: &str = "TELEMETRY_MB";

/// Entries and bytes that can wait.
const MOST: usize = 100_000;
const MOST_BYTES: usize = 64 * 1024 * 1024;
/// Written at once, in one transaction.
const BATCH: usize = 2000;
const TRIM_EVERY: Duration = Duration::from_secs(60);

/// How much is kept.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keep {
    pub days: u32,
    pub megabytes: u64,
}

impl Default for Keep {
    fn default() -> Self {
        Self {
            days: 14,
            megabytes: 1024,
        }
    }
}

impl Keep {
    /// From `TELEMETRY_DAYS` and `TELEMETRY_MB`.
    pub fn parse(days: Option<&str>, megabytes: Option<&str>) -> Result<Self> {
        let mut keep = Self::default();
        if let Some(days) = days.map(str::trim).filter(|days| !days.is_empty()) {
            keep.days = days
                .parse()
                .ok()
                .filter(|days| (1..=3650).contains(days))
                .ok_or_else(|| format!("{TELEMETRY_DAYS} must be a number of days, 1 to 3650"))?;
        }
        if let Some(mb) = megabytes.map(str::trim).filter(|mb| !mb.is_empty()) {
            keep.megabytes = mb.parse().ok().filter(|mb| *mb >= 10).ok_or_else(|| {
                format!("{TELEMETRY_MB} must be a number of megabytes, 10 or more")
            })?;
        }
        Ok(keep)
    }
}

enum Entry {
    Request(Request),
    Line(NewLine),
    /// Answered when everything before it is written.
    Finish(mpsc::SyncSender<()>),
}

impl Entry {
    fn size(&self) -> usize {
        match self {
            Entry::Request(request) => 200 + request.name.len(),
            Entry::Line(line) => 100 + line.message.len(),
            Entry::Finish(_) => 0,
        }
    }
}

struct Sink {
    send: mpsc::SyncSender<Entry>,
    bytes: AtomicUsize,
    dropped: AtomicU64,
}

static SINK: OnceLock<Sink> = OnceLock::new();

impl Sink {
    fn add(&self, entry: Entry) {
        let size = entry.size();
        let before = self.bytes.fetch_add(size, Ordering::Relaxed);
        if before + size > MOST_BYTES || self.send.try_send(entry).is_err() {
            self.bytes.fetch_sub(size, Ordering::Relaxed);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// From here on, requests and lines are stored in `folder`. Once per process.
pub fn start(folder: &Folder, keep: Keep) -> Result<()> {
    let mut telemetry = folder.telemetry()?;
    let (send, entries) = mpsc::sync_channel(MOST);
    let sink = Sink {
        send,
        bytes: AtomicUsize::new(0),
        dropped: AtomicU64::new(0),
    };
    if SINK.set(sink).is_err() {
        return Err("telemetry started twice".into());
    }
    // Before any request, so that a file that is too large shrinks first.
    trim(&mut telemetry, keep);
    std::thread::Builder::new()
        .name("telemetry".into())
        .spawn(move || write(telemetry, &entries, keep))
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// One request that was answered. Never waits.
pub fn request(request: Request) {
    if let Some(sink) = SINK.get() {
        sink.add(Entry::Request(request));
    }
}

/// One log line. Never waits.
pub fn line(level: Level, request: Option<RequestId>, endpoint: Option<&str>, message: &str) {
    if let Some(sink) = SINK.get() {
        sink.add(Entry::Line(NewLine {
            at_ms: milliseconds(SystemTime::now()) as i64,
            request: request.map(|id| id.number() as i64),
            level: level as u8,
            endpoint: endpoint.map(String::from),
            message: message.into(),
        }));
    }
}

/// Before the program ends. Waits only briefly.
pub fn finish() {
    let Some(sink) = SINK.get() else {
        return;
    };
    let (done, finished) = mpsc::sync_channel(1);
    if sink.send.try_send(Entry::Finish(done)).is_ok() {
        let _ = finished.recv_timeout(Duration::from_secs(2));
    }
}

fn trim(telemetry: &mut Telemetry, keep: Keep) {
    let now = milliseconds(SystemTime::now()) as i64;
    let oldest = now - i64::from(keep.days) * 86_400_000;
    if let Err(problem) = telemetry.trim(oldest, keep.megabytes * 1024 * 1024) {
        log_warn!("old telemetry cannot be deleted: {problem}");
    }
}

fn write(mut telemetry: Telemetry, entries: &mpsc::Receiver<Entry>, keep: Keep) {
    let sink = SINK.get().expect("is set before");
    let mut next_trim = Instant::now() + TRIM_EVERY;
    let mut warned: Option<Instant> = None;
    let (mut requests, mut lines, mut finished) = (Vec::new(), Vec::new(), Vec::new());
    loop {
        let wait = next_trim.saturating_duration_since(Instant::now());
        let mut next = match entries.recv_timeout(wait) {
            Ok(entry) => Some(entry),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let mut count = 0;
        while let Some(entry) = next.take() {
            sink.bytes.fetch_sub(entry.size(), Ordering::Relaxed);
            match entry {
                Entry::Request(request) => requests.push(request),
                Entry::Line(line) => lines.push(line),
                Entry::Finish(done) => finished.push(done),
            }
            count += 1;
            if count < BATCH {
                next = entries.try_recv().ok();
            }
        }
        if !requests.is_empty() || !lines.is_empty() {
            if let Err(problem) = telemetry.write(&requests, &lines) {
                let lost = (requests.len() + lines.len()) as u64;
                sink.dropped.fetch_add(lost, Ordering::Relaxed);
                // The warning is stored too, so not more than once a minute.
                if warned.is_none_or(|at| at.elapsed() > TRIM_EVERY) {
                    warned = Some(Instant::now());
                    log_warn!("telemetry cannot be stored: {problem}");
                }
            }
            requests.clear();
            lines.clear();
        }
        let dropped = sink.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            let now = milliseconds(SystemTime::now()) as i64;
            if telemetry.add_dropped(now, dropped).is_err() {
                // Counted again, for later.
                sink.dropped.fetch_add(dropped, Ordering::Relaxed);
            }
        }
        for done in finished.drain(..) {
            let _ = done.try_send(());
        }
        if Instant::now() >= next_trim {
            trim(&mut telemetry, keep);
            next_trim = Instant::now() + TRIM_EVERY;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_says_how_much_is_kept() {
        assert_eq!(Keep::parse(None, None), Ok(Keep::default()));
        assert_eq!(Keep::parse(Some(""), Some(" ")), Ok(Keep::default()));
        let keep = Keep::parse(Some("2"), Some("50")).unwrap();
        assert_eq!((keep.days, keep.megabytes), (2, 50));
        for (days, mb) in [("0", "50"), ("x", "50"), ("2", "9"), ("2", "-1")] {
            assert!(Keep::parse(Some(days), Some(mb)).is_err(), "{days} {mb}");
        }
    }
}
