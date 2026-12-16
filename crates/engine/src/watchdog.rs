//! One thread that stops every runtime whose deadline has passed.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use deno_core::v8::IsolateHandle;

use crate::runtime::StopReason;

/// How often to stop a runtime again while its call has not ended.
const REPEAT: Duration = Duration::from_millis(5);

type Key = (Instant, u64);

#[derive(Default)]
pub struct Watchdog {
    armed: Mutex<BTreeMap<Key, (IsolateHandle, Arc<StopReason>)>>,
    changed: Condvar,
    next: AtomicU64,
}

/// Disarms on drop. Once dropped, the watchdog can no longer stop this call.
pub struct Armed(u64);

impl Drop for Armed {
    fn drop(&mut self) {
        let mut armed = Watchdog::global().armed.lock().unwrap();
        armed.retain(|(_, id), _| *id != self.0);
    }
}

impl Watchdog {
    pub fn global() -> &'static Self {
        static WATCHDOG: OnceLock<&'static Watchdog> = OnceLock::new();
        WATCHDOG.get_or_init(|| {
            let watchdog: &'static Watchdog = Box::leak(Box::default());
            std::thread::spawn(|| watchdog.run());
            watchdog
        })
    }

    pub fn arm(&self, deadline: Instant, isolate: IsolateHandle, stop: Arc<StopReason>) -> Armed {
        let key = (deadline, self.next.fetch_add(1, Ordering::Relaxed));
        let mut armed = self.armed.lock().unwrap();
        armed.insert(key, (isolate, stop));
        if armed
            .first_key_value()
            .is_some_and(|(first, _)| *first == key)
        {
            self.changed.notify_one();
        }
        Armed(key.1)
    }

    fn run(&self) {
        let mut armed = self.armed.lock().unwrap();
        loop {
            let Some((&(deadline, _), _)) = armed.first_key_value() else {
                armed = self.changed.wait(armed).unwrap();
                continue;
            };
            let wait = deadline.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                armed = self.changed.wait_timeout(armed, wait).unwrap().0;
                continue;
            }
            if let Some(((_, id), (isolate, stop))) = armed.pop_first() {
                stop.set(StopReason::TIME);
                isolate.terminate_execution();
                // Fire again until disarmed. Reporting the error can call back
                // into app code, such as `Error.prepareStackTrace`.
                armed.insert((Instant::now() + REPEAT, id), (isolate, stop));
            }
        }
    }
}
