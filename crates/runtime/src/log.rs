//! Writes the log to our error output, from a thread of its own. Whoever reads
//! it can be slow, stuck or gone, and the server has to go on in each case. When
//! too much waits, lines are dropped and counted.
//!
//! On a terminal, lines are text for people. Otherwise each is a JSON object, for
//! programs that collect logs. `LOG_FORMAT` chooses, and `LOG_LEVEL` the least
//! important level that is written. A line written while a request is answered
//! carries the request's ID.

use std::fmt::{self, Write as _};
use std::future::Future;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

pub const LOG_FORMAT: &str = "LOG_FORMAT";
pub const LOG_LEVEL: &str = "LOG_LEVEL";

/// Lines and bytes that can wait.
const MOST: usize = 10_000;
const MOST_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub const ALL: [Level; 4] = [Level::Debug, Level::Info, Level::Warn, Level::Error];

    pub fn name(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }

    /// As workers send it. Anything unknown is the most important, since a
    /// worker could lie to hide a line.
    pub fn from_number(number: u8) -> Self {
        Self::ALL
            .get(number as usize)
            .copied()
            .unwrap_or(Level::Error)
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.name() == name)
    }
}

/// Identifies one request. It grows with time, which makes it fast to store
/// and to sort, and its last 20 bits are random, so that it says little about
/// how many requests there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RequestId(u64);

/// Crockford's base 32: no I, L, O or U, which could be misread.
const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RANDOM_BITS: u32 = 20;

impl RequestId {
    pub fn new() -> Self {
        let mut random = [0; 4];
        aws_lc_rs::rand::fill(&mut random).expect("the system has random numbers");
        let random = u64::from(u32::from_le_bytes(random)) & ((1 << RANDOM_BITS) - 1);
        Self(milliseconds(SystemTime::now()) << RANDOM_BITS | random)
    }

    pub fn number(self) -> u64 {
        self.0
    }

    pub fn from_number(number: u64) -> Self {
        Self(number)
    }

    /// The other way around from showing it. Small letters and misread ones are
    /// accepted, as people type them.
    pub fn parse(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > 13 {
            return None;
        }
        let mut number: u64 = 0;
        for byte in text.bytes() {
            let byte = match byte.to_ascii_uppercase() {
                b'O' => b'0',
                b'I' | b'L' => b'1',
                byte => byte,
            };
            let digit = DIGITS.iter().position(|&known| known == byte)?;
            number = number.checked_mul(32)?.checked_add(digit as u64)?;
        }
        Some(Self(number))
    }
}

impl Default for RequestId {
    fn default() -> Self {
        Self::new()
    }
}

/// Always 13 letters, so that IDs sort as text the same as by time.
impl fmt::Display for RequestId {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        let mut text = [0; 13];
        for (place, digit) in text.iter_mut().rev().enumerate() {
            *digit = DIGITS[(self.0 >> (5 * place) & 31) as usize];
        }
        out.write_str(std::str::from_utf8(&text).expect("is ASCII"))
    }
}

tokio::task_local! {
    static REQUEST: RequestId;
}

/// Runs `answering` with `id` as the current request.
pub async fn within<F: Future>(id: RequestId, answering: F) -> F::Output {
    REQUEST.scope(id, answering).await
}

/// The request being answered, if any.
pub fn request() -> Option<RequestId> {
    REQUEST.try_with(|id| *id).ok()
}

fn milliseconds(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    since.as_millis() as u64
}

/// Such as 2026-12-18T09:30:00.250Z, in UTC.
fn timestamp(milliseconds: u64) -> String {
    let (days, rest) = (milliseconds / 86_400_000, milliseconds % 86_400_000);
    let (year, month, day) = civil(days as i64);
    let (seconds, milli) = (rest / 1000, rest % 1000);
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

/// The date of a day counted from 1970-01-01, by Howard Hinnant's method.
fn civil(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = (of_year - (153 * shifted + 2) / 5 + 1) as u32;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// How lines are written, chosen once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub json: bool,
    pub least: Level,
}

impl Style {
    /// From `LOG_FORMAT` and `LOG_LEVEL`. A value that is not known is a problem
    /// for the caller to report.
    pub fn from_env(
        format: Option<&str>,
        level: Option<&str>,
        is_terminal: bool,
    ) -> Result<Self, String> {
        let json = match format.map(str::trim) {
            None | Some("") => !is_terminal,
            Some("json") => true,
            Some("text") => false,
            Some(_) => return Err(format!("{LOG_FORMAT} must be json or text")),
        };
        let least = match level.map(str::trim) {
            None | Some("") => Level::Info,
            Some(name) => Level::named(&name.to_ascii_lowercase())
                .ok_or_else(|| format!("{LOG_LEVEL} must be one of debug, info, warn or error"))?,
        };
        Ok(Self { json, least })
    }

    /// What the process's own environment asks for. Problems were reported when
    /// it started; here the defaults apply.
    fn of_this_process() -> Self {
        let format = std::env::var(LOG_FORMAT).ok();
        let level = std::env::var(LOG_LEVEL).ok();
        let terminal = std::io::stderr().is_terminal();
        Self::from_env(format.as_deref(), level.as_deref(), terminal).unwrap_or(Self {
            json: !terminal,
            least: Level::Info,
        })
    }

    fn line(&self, entry: &Entry) -> String {
        if self.json {
            let mut line = json!({
                "time": timestamp(entry.time),
                "level": entry.level.name(),
            });
            if let Some(id) = entry.request {
                line["request"] = id.to_string().into();
            }
            if let Some(endpoint) = entry.endpoint {
                line["endpoint"] = endpoint.into();
            }
            line["message"] = entry.message.into();
            return format!("{line}\n");
        }
        let mut line = String::new();
        if entry.level != Level::Info {
            let _ = write!(line, "{}: ", entry.level.name());
        }
        if let Some(id) = entry.request {
            let _ = write!(line, "[{id}] ");
        }
        if let Some(endpoint) = entry.endpoint {
            let _ = write!(line, "{endpoint}: ");
        }
        let _ = writeln!(line, "{}", entry.message);
        line
    }
}

static STYLE: OnceLock<Style> = OnceLock::new();

/// Before the first line. For `dev`, which always shows text and debug lines.
pub fn set_style(style: Style) {
    let _ = STYLE.set(style);
}

fn style() -> &'static Style {
    STYLE.get_or_init(Style::of_this_process)
}

/// Whether a line of `level` would be written.
pub fn shows(level: Level) -> bool {
    level >= style().least
}

pub struct Entry<'a> {
    pub time: u64,
    pub level: Level,
    pub request: Option<RequestId>,
    pub endpoint: Option<&'a str>,
    pub message: &'a str,
}

enum Message {
    Text(String),
    /// Answered when everything before it is written.
    Finish(mpsc::SyncSender<()>),
}

struct Log {
    send: mpsc::SyncSender<Message>,
    bytes: AtomicUsize,
    dropped: AtomicU64,
}

impl Log {
    fn add(&self, text: String) {
        let size = text.len();
        let before = self.bytes.fetch_add(size, Ordering::Relaxed);
        if before + size > MOST_BYTES || self.send.try_send(Message::Text(text)).is_err() {
            self.bytes.fetch_sub(size, Ordering::Relaxed);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn write(&self, messages: &mpsc::Receiver<Message>, style: &Style, mut out: impl Write) {
        for message in messages {
            match message {
                Message::Text(text) => {
                    let _ = out.write_all(text.as_bytes());
                    self.bytes.fetch_sub(text.len(), Ordering::Relaxed);
                }
                Message::Finish(done) => drop(done.try_send(())),
            }
            let dropped = self.dropped.swap(0, Ordering::Relaxed);
            if dropped > 0 {
                let message = format!("{dropped} log entries were lost: nobody read them in time");
                let entry = Entry {
                    time: milliseconds(SystemTime::now()),
                    level: Level::Warn,
                    request: None,
                    endpoint: None,
                    message: &message,
                };
                let _ = out.write_all(style.line(&entry).as_bytes());
            }
        }
    }
}

fn shared() -> &'static Log {
    static LOG: OnceLock<Log> = OnceLock::new();
    let mut messages = None;
    let log = LOG.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel(MOST);
        messages = Some(receive);
        Log {
            send,
            bytes: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        }
    });
    if let Some(messages) = messages {
        std::thread::spawn(move || log.write(&messages, style(), std::io::stderr()));
    }
    log
}

/// One entry of the server's own, with the current request. Never waits.
pub fn add(level: Level, message: fmt::Arguments) {
    if shows(level) {
        let message = message.to_string();
        add_from(level, None, &message);
    }
}

/// One entry, which `endpoint` logged or caused. Never waits.
pub fn add_from(level: Level, endpoint: Option<&str>, message: &str) {
    if !shows(level) {
        return;
    }
    let entry = Entry {
        time: milliseconds(SystemTime::now()),
        level,
        request: request(),
        endpoint,
        message,
    };
    shared().add(style().line(&entry));
}

/// Before the program ends, so that the last lines are not lost. Waits only
/// briefly if nobody reads them.
pub fn finish() {
    let (done, finished) = mpsc::sync_channel(1);
    if shared().send.try_send(Message::Finish(done)).is_ok() {
        let _ = finished.recv_timeout(Duration::from_secs(1));
    }
}

/// Something the operator may want to know.
macro_rules! log {
    ($($part:tt)*) => { $crate::log::add($crate::log::Level::Info, format_args!($($part)*)) };
}
/// Something that went wrong, and that the server could go on from.
macro_rules! log_warn {
    ($($part:tt)*) => { $crate::log::add($crate::log::Level::Warn, format_args!($($part)*)) };
}
/// Something that failed.
macro_rules! log_error {
    ($($part:tt)*) => { $crate::log::add($crate::log::Level::Error, format_args!($($part)*)) };
}
pub(crate) use {log, log_error, log_warn};

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: Style = Style {
        json: false,
        least: Level::Info,
    };

    #[test]
    fn a_stuck_reader_costs_lines_but_no_time() {
        let (send, messages) = mpsc::sync_channel(3);
        let log = Log {
            send,
            bytes: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        };
        // Nobody reads yet.
        log.add("x".repeat(MOST_BYTES + 1));
        for line in ["a\n", "b\n", "c\n", "d\n"] {
            log.add(line.into());
        }
        let mut out = Vec::new();
        std::thread::scope(|scope| {
            let Log { send, .. } = &log;
            let (done, finished) = mpsc::sync_channel(1);
            let (log, out) = (&log, &mut out);
            let writing = scope.spawn(move || {
                // Ends after the last message, unlike the real one.
                let messages: Vec<_> = (0..4).map(|_| messages.recv().unwrap()).collect();
                let (again, receive) = mpsc::sync_channel(4);
                messages
                    .into_iter()
                    .for_each(|one| again.send(one).unwrap());
                drop(again);
                log.write(&receive, &TEXT, out);
            });
            send.send(Message::Finish(done)).unwrap();
            finished.recv().unwrap();
            writing.join().unwrap();
        });
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with("a\nwarn: 2 log entries were lost"),
            "{text}"
        );
        assert!(text.ends_with("b\nc\n"), "{text}");
        assert_eq!(log.bytes.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn request_ids_sort_by_time_and_read_back() {
        let first = RequestId::new();
        std::thread::sleep(Duration::from_millis(2));
        let second = RequestId::new();
        assert!(first < second);
        assert!(first.to_string() < second.to_string());
        assert_eq!(first.to_string().len(), 13);
        assert_eq!(RequestId::parse(&first.to_string()), Some(first));
        let typed = first.to_string().to_lowercase().replace('0', "o");
        assert_eq!(RequestId::parse(&typed), Some(first));
        assert_eq!(RequestId::from_number(0).to_string(), "0000000000000");
        assert_eq!(
            RequestId::from_number(u64::MAX).to_string(),
            "FZZZZZZZZZZZZ"
        );
        assert_eq!(RequestId::parse("FZZZZZZZZZZZZ"), Some(RequestId(u64::MAX)));
        for wrong in ["", "G0000000000000", "U", "ZZZZZZZZZZZZZZ", "-1"] {
            assert_eq!(RequestId::parse(wrong), None, "{wrong}");
        }
        // Until the year 2223, the number fits in SQLite's signed integers.
        let later = SystemTime::UNIX_EPOCH + Duration::from_secs(8_000_000_000);
        assert!(milliseconds(later) << RANDOM_BITS < i64::MAX as u64);
    }

    #[test]
    fn times_are_utc() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(timestamp(1_797_586_200_250), "2026-12-18T09:30:00.250Z");
        assert_eq!(timestamp(4_107_542_399_999), "2100-02-28T23:59:59.999Z");
    }

    #[test]
    fn lines_are_text_or_json() {
        let id = RequestId::from_number(1_797_586_200_250 << RANDOM_BITS);
        let entry = Entry {
            time: 1_797_586_200_250,
            level: Level::Error,
            request: Some(id),
            endpoint: Some("orders.create"),
            message: "said \"no\"",
        };
        assert_eq!(
            TEXT.line(&entry),
            format!("error: [{id}] orders.create: said \"no\"\n")
        );
        let json = Style { json: true, ..TEXT };
        let line: serde_json::Value = serde_json::from_str(&json.line(&entry)).unwrap();
        assert_eq!(
            line,
            json!({
                "time": "2026-12-18T09:30:00.250Z",
                "level": "error",
                "request": id.to_string(),
                "endpoint": "orders.create",
                "message": "said \"no\"",
            })
        );
        let plain = Entry {
            level: Level::Info,
            request: None,
            endpoint: None,
            ..entry
        };
        assert_eq!(TEXT.line(&plain), "said \"no\"\n");
        let line: serde_json::Value = serde_json::from_str(&json.line(&plain)).unwrap();
        assert_eq!(line.as_object().unwrap().len(), 3);
    }

    #[test]
    fn the_environment_chooses_the_style() {
        let style = |format, level, terminal| Style::from_env(format, level, terminal);
        assert_eq!(style(None, None, true), Ok(TEXT));
        let json = Style {
            json: true,
            least: Level::Info,
        };
        assert_eq!(style(None, None, false), Ok(json));
        assert_eq!(style(Some("text"), None, false), Ok(TEXT));
        assert_eq!(
            style(Some("json"), Some("DEBUG"), true).unwrap().least,
            Level::Debug
        );
        assert_eq!(style(None, Some("warn"), true).unwrap().least, Level::Warn);
        assert!(style(Some("yaml"), None, true).is_err());
        assert!(style(None, Some("verbose"), true).is_err());
        assert_eq!(Level::from_number(2), Level::Warn);
        assert_eq!(Level::from_number(9), Level::Error);
    }
}
