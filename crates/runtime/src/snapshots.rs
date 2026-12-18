//! The daily snapshot of a running server.

use std::sync::Arc;
use std::time::Duration;

use app_data::Folder;

use crate::log::{log, log_error};

/// How often to look whether it is another day.
const PAUSE: Duration = Duration::from_secs(10 * 60);
/// After a failure, which the log tells every time.
const LONG_PAUSE: Duration = Duration::from_secs(60 * 60);

/// Goes on for as long as the process.
pub fn snapshot_daily(data: Arc<Folder>) {
    let work = move || {
        loop {
            let pause = match data.snapshot_daily() {
                Ok(made) => {
                    if let Some(name) = made {
                        log!("made the snapshot {name}");
                    }
                    PAUSE
                }
                Err(problem) => {
                    log_error!("there is no snapshot for today: {problem}");
                    LONG_PAUSE
                }
            };
            std::thread::sleep(pause);
        }
    };
    let thread = std::thread::Builder::new().name("snapshots".into());
    if let Err(error) = thread.spawn(work) {
        log_error!("there will be no daily snapshots: {error}");
    }
}
