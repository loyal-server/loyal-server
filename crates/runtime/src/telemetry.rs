//! Stores requests and log lines in `telemetry.db`, from a thread of its own. A
//! request never waits for it: when too much waits, or the disk is full,
//! entries are dropped and counted.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use app_data::Folder;
use std::collections::BTreeMap;

use app_data::telemetry::{
    Key, Kind, NewLine, PAGE_VIEWS, Request, SUMMARY_DAYS, Summary, Telemetry, time_of,
};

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
/// How long summaries are added up in memory. `stats` is this much behind.
const SUMMARY_EVERY: Duration = Duration::from_secs(5);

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
    /// Is only counted if the second is false.
    Request(Request, bool),
    Line(NewLine),
    /// Answered when everything before it is written.
    Finish(mpsc::SyncSender<()>),
}

impl Entry {
    fn size(&self) -> usize {
        match self {
            Entry::Request(request, _) => 200 + request.name.len(),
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

/// One request that was answered, which is stored if `store`, and else only
/// counted. Never waits.
pub fn request(request: Request, store: bool) {
    if let Some(sink) = SINK.get() {
        sink.add(Entry::Request(request, store));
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
    let days = i64::from(keep.days);
    let oldest = now - days * 86_400_000;
    let oldest_summary = now - days.max(SUMMARY_DAYS) * 86_400_000;
    if let Err(problem) = telemetry.trim(oldest, oldest_summary, keep.megabytes * 1024 * 1024) {
        log_warn!("old telemetry cannot be deleted: {problem}");
    }
}

/// Error codes of limits that requests can hit.
const LIMITS: [&str; 7] = [
    "too_many",
    "busy",
    "time_limit",
    "memory_limit",
    "too_large",
    "too_slow",
    "invalid_token",
];

/// Adds `request` to the summary of its minute.
fn count(summaries: &mut BTreeMap<Key, Summary>, request: &Request) {
    // Files, and pages that are not there, would make a row for each name.
    let name = match (request.kind, request.status) {
        (Kind::File, _) if request.name == PAGE_VIEWS => request.name.clone(),
        (Kind::File, _) | (Kind::Page, 404) => String::new(),
        _ => request.name.clone(),
    };
    let minute = time_of(request.id) / 60_000;
    let summary = summaries.entry((minute, request.kind, name)).or_default();
    summary.calls += 1;
    summary.errors += i64::from(request.status >= 500);
    summary.refused += i64::from((400..500).contains(&request.status));
    let code = request.error.as_deref().unwrap_or_default();
    summary.limited += i64::from(request.status == 429 || LIMITS.contains(&code));
    summary.took.add(request.took_us);
    summary.queued_us += request.queued_us.unwrap_or(0);
    summary.writing_us += request.writing_us.unwrap_or(0);
    summary.memory = summary.memory.max(request.memory.unwrap_or(0));
}

fn write(mut telemetry: Telemetry, entries: &mpsc::Receiver<Entry>, keep: Keep) {
    let sink = SINK.get().expect("is set before");
    let mut next_trim = Instant::now() + TRIM_EVERY;
    let mut next_summary = Instant::now() + SUMMARY_EVERY;
    let mut warned: Option<Instant> = None;
    let (mut requests, mut lines, mut finished) = (Vec::new(), Vec::new(), Vec::new());
    let mut summaries = BTreeMap::new();
    loop {
        let soonest = match summaries.is_empty() {
            true => next_trim,
            false => next_trim.min(next_summary),
        };
        let wait = soonest.saturating_duration_since(Instant::now());
        let (mut next, is_over) = match entries.recv_timeout(wait) {
            Ok(entry) => (Some(entry), false),
            Err(mpsc::RecvTimeoutError::Timeout) => (None, false),
            Err(mpsc::RecvTimeoutError::Disconnected) => (None, true),
        };
        let mut count_now = 0;
        while let Some(entry) = next.take() {
            sink.bytes.fetch_sub(entry.size(), Ordering::Relaxed);
            match entry {
                Entry::Request(request, store) => {
                    count(&mut summaries, &request);
                    if store {
                        requests.push(request);
                    }
                }
                Entry::Line(line) => lines.push(line),
                Entry::Finish(done) => finished.push(done),
            }
            count_now += 1;
            if count_now < BATCH {
                next = entries.try_recv().ok();
            }
        }
        let mut problem = None;
        if !requests.is_empty() || !lines.is_empty() {
            if let Err(error) = telemetry.write(&requests, &lines) {
                let lost = (requests.len() + lines.len()) as u64;
                sink.dropped.fetch_add(lost, Ordering::Relaxed);
                problem = Some(error);
            }
            requests.clear();
            lines.clear();
        }
        let is_time = Instant::now() >= next_summary;
        if !summaries.is_empty() && (is_time || !finished.is_empty() || is_over) {
            // They are lost if this fails, and the dropped ones show it.
            if let Err(error) = telemetry.add_summaries(&summaries) {
                let lost = summaries.values().map(|summary| summary.calls as u64).sum();
                sink.dropped.fetch_add(lost, Ordering::Relaxed);
                problem = Some(error);
            }
            summaries.clear();
            next_summary = Instant::now() + SUMMARY_EVERY;
        }
        if let Some(problem) = problem {
            // The warning is stored too, so not more than once a minute.
            if warned.is_none_or(|at| at.elapsed() > TRIM_EVERY) {
                warned = Some(Instant::now());
                log_warn!("telemetry cannot be stored: {problem}");
            }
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
        if is_over {
            return;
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
