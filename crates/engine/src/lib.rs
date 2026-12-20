//! Runs app code on V8. All use of `deno_core` is in this crate.
//!
//! An app is loaded once, by [`make_snapshot`], and every [`Runtime`] starts as
//! a copy of that snapshot. The two must run in different processes, and a
//! process can only use one snapshot: V8 aborts or crashes otherwise.
//!
//! V8 is not a complete sandbox, and some code cannot be stopped from inside
//! the process. Callers must lock the process down and be ready to kill it.

mod buffers;
mod crypto;
mod host;
mod runtime;
mod snapshot;
mod watchdog;

use std::fmt;
use std::time::Duration;

pub use host::{Allow, Line, Logs, Request};
pub use runtime::Runtime;
pub use snapshot::{Loaded, make_snapshot};

/// The name that app code has in stack traces.
pub const APP_URL: &str = "app:///server/app.js";

const MB: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// For one call, including time spent waiting.
    pub time: Duration,
    pub heap: usize,
    /// `ArrayBuffer`s live outside the heap.
    pub buffers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(5),
            heap: 64 * MB,
            buffers: 64 * MB,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    Time,
    Memory,
    App(AppError),
    /// The handler threw one of its endpoint's declared errors, by this code.
    Declared(String),
}

/// Something app code threw.
#[derive(Debug, Clone, PartialEq)]
pub struct AppError {
    pub message: String,
    /// Positions refer to [`APP_URL`].
    pub stack: Option<String>,
}

impl AppError {
    /// App code decides what its errors say, and how long they are.
    const LONGEST: usize = 16 * 1024;

    fn new(message: &str, stack: Option<&str>) -> Self {
        let cut = |text: &str| text[..text.floor_char_boundary(Self::LONGEST)].to_string();
        Self {
            message: cut(message),
            stack: stack.map(cut),
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.stack.as_ref().unwrap_or(&self.message))
    }
}

impl std::error::Error for AppError {}

impl From<deno_core::error::CoreError> for AppError {
    fn from(error: deno_core::error::CoreError) -> Self {
        match error.into_kind() {
            deno_core::error::CoreErrorKind::Js(error) => (&*error).into(),
            other => Self::new(&other.to_string(), None),
        }
    }
}

impl From<&deno_core::error::JsError> for AppError {
    fn from(error: &deno_core::error::JsError) -> Self {
        let message = error.exception_message.trim_start_matches("Uncaught ");
        let message = message.trim_start_matches("(in promise) ");
        match &error.stack {
            Some(stack) => Self::new(message, Some(stack)),
            // Syntax errors have a position but no stack.
            None => {
                let at = |frame: &deno_core::error::JsStackFrame| {
                    let file = frame.file_name.as_ref()?;
                    let (line, column) = (frame.line_number?, frame.column_number?);
                    Some(format!("{message}\n    at {file}:{line}:{column}"))
                };
                let stack = error.frames.first().and_then(at);
                Self::new(message, stack.as_deref())
            }
        }
    }
}

impl From<&str> for AppError {
    fn from(message: &str) -> Self {
        Self::new(message, None)
    }
}

/// Call this before the process locks itself down. On x64 Linux, V8's platform
/// asks the kernel's version with `uname` the first time one is made, to know
/// whether it can protect compiled code with memory keys, and stops if it is
/// refused. It keeps the answer for the life of the process, so a platform made
/// and dropped here asks while it may. The platform that runs the app later is
/// refused the key, and goes on without one.
///
/// It must be the single-threaded platform. To `new_default_platform`, a pool of
/// 0 threads means one for each processor but one, and Linux can still count
/// them just after they are joined, when the process may no longer lock down.
pub fn ask_the_kernel_first() {
    drop(deno_core::v8::new_single_threaded_default_platform(false));
}

/// Call this before the process loses access to files. V8 reads `/dev/urandom`
/// for every runtime, and quietly uses the clock instead if it cannot.
pub fn use_system_randomness() {
    deno_core::v8::V8::set_entropy_source(|buffer| getrandom::fill(buffer).is_ok());
}
