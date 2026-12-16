//! Writes the log to our error output, from a thread of its own. Whoever reads
//! it can be slow, stuck or gone, and the server has to go on in each case. When
//! too much waits, lines are dropped and counted.

use std::io::Write;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{OnceLock, mpsc};
use std::time::Duration;

/// Lines and bytes that can wait.
const MOST: usize = 10_000;
const MOST_BYTES: usize = 16 * 1024 * 1024;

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

    fn write(&self, messages: &mpsc::Receiver<Message>, mut out: impl Write) {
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
                let _ = writeln!(
                    out,
                    "{dropped} log entries were lost: nobody read them in time"
                );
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
        std::thread::spawn(move || log.write(&messages, std::io::stderr()));
    }
    log
}

/// One entry. Never waits.
pub fn add(text: std::fmt::Arguments) {
    shared().add(format!("{text}\n"));
}

/// Before the program ends, so that the last lines are not lost. Waits only
/// briefly if nobody reads them.
pub fn finish() {
    let (done, finished) = mpsc::sync_channel(1);
    if shared().send.try_send(Message::Finish(done)).is_ok() {
        let _ = finished.recv_timeout(Duration::from_secs(1));
    }
}

macro_rules! log {
    ($($part:tt)*) => { $crate::log::add(format_args!($($part)*)) };
}
pub(crate) use log;

#[cfg(test)]
mod tests {
    use super::*;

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
                log.write(&receive, out);
            });
            send.send(Message::Finish(done)).unwrap();
            finished.recv().unwrap();
            writing.join().unwrap();
        });
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("a\n2 log entries were lost"), "{text}");
        assert!(text.ends_with("b\nc\n"), "{text}");
        assert_eq!(log.bytes.load(Ordering::Relaxed), 0);
    }
}
