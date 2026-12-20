//! The functions written in Rust that app code can reach, through `setup.js`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use deno_core::{
    Extension, ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader,
    ModuleResolveResponse, ModuleSpecifier, OpState, ResolutionKind, extension, op2,
};
use deno_error::JsErrorBox;
use tokio::sync::{mpsc, oneshot};

use crate::APP_URL;
use crate::crypto::{op_equal, op_hash, op_hmac, op_random};

/// Every operation left working. All others, including most of those
/// `deno_core` registers for itself, are disabled.
const ALLOWED_OPS: &[&str] = &[
    "op_equal",
    "op_hash",
    "op_hmac",
    "op_log",
    "op_random",
    "op_request",
    "op_sleep",
    "op_track",
    // Called once by `deno_core`'s startup script, before app code exists.
    "op_get_extras_binding_object",
    "op_set_captured_bootstrap",
    "op_get_ext_import_meta_proto",
    // Used by `deno_core`'s event loop to run promise callbacks and to turn an
    // unhandled rejection into the failure of the current call.
    "op_run_microtasks",
    "op_drain_pending_rejections",
    "op_dispatch_exception",
    // Needed only while building a snapshot.
    "op_get_shared_array_buffer_constructor",
];

/// What one call has logged. Past the limit, lines are dropped and counted, so
/// logging cannot use up memory.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Logs {
    pub lines: Vec<Line>,
    pub dropped: u64,
    /// What `track` was given, as JSON. The server has to check it.
    pub tracked: Vec<String>,
    /// Bytes of the heap in use when the call ended.
    pub memory: usize,
    bytes: usize,
}

impl Logs {
    const MAX_BYTES: usize = 256 * 1024;
    /// Counted per line, so a flood of empty lines is limited too.
    const LINE_COST: usize = 64;

    fn push(&mut self, line: Line) {
        let cost = line.text.len() + Self::LINE_COST;
        if self.bytes + cost > Self::MAX_BYTES {
            self.dropped += 1;
            return;
        }
        self.bytes += cost;
        self.lines.push(line);
    }
}

/// One logged line.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// 0 for debug, 1 for info, 2 for warnings and 3 for errors. App code can
    /// pass anything, so the server has to check it.
    pub level: u32,
    pub text: String,
}

pub type SharedLogs = Rc<RefCell<Logs>>;

#[op2(fast)]
fn op_log(state: &mut OpState, #[smi] level: u32, #[string] text: String) {
    let line = Line { level, text };
    state.borrow::<SharedLogs>().borrow_mut().push(line);
}

/// Entries of one call, at most, and the bytes of each.
const MOST_TRACKED: usize = 100;
const LONGEST_TRACKED: usize = 1024;

#[op2(fast)]
fn op_track(state: &mut OpState, #[string] entry: String) {
    let mut logs = state.borrow::<SharedLogs>().borrow_mut();
    if logs.tracked.len() < MOST_TRACKED && entry.len() <= LONGEST_TRACKED {
        logs.tracked.push(entry);
    }
}

#[op2]
async fn op_sleep(#[smi] ms: u32) {
    tokio::time::sleep(Duration::from_millis(ms.into())).await;
}

/// Something app code asks the server during a call. Both texts are JSON.
#[derive(Debug)]
pub struct Request {
    pub text: String,
    pub answer: oneshot::Sender<String>,
}

/// What the handler gets to make requests with. It does not limit what code that
/// has broken out of V8 can send, so the server must check every request.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Allow {
    pub fetch: bool,
    pub db: bool,
    /// `request`, which sends any JSON, instead of `fetch`, `crypto`, `env`,
    /// `settings` and `features`.
    pub any: bool,
}

/// Absent unless the server allows requests for this call.
pub struct Requests {
    pub server: mpsc::UnboundedSender<Request>,
    pub waiting: usize,
}

impl Requests {
    /// These texts are outside V8's heap, so its limit does not count them.
    const MOST: usize = 16;
    /// Enough for 1 MB of content, which is longer as JSON.
    const LONGEST: usize = 2 * 1024 * 1024;
}

#[op2]
#[string]
async fn op_request(
    state: Rc<RefCell<OpState>>,
    #[string] text: String,
) -> Result<String, JsErrorBox> {
    let refused = |reason: &'static str| Err(JsErrorBox::generic(reason));
    let answer = {
        let mut state = state.borrow_mut();
        let Some(requests) = state.try_borrow_mut::<Requests>() else {
            return refused("requests are not available here");
        };
        if text.len() > Requests::LONGEST {
            return refused("the request is too large");
        }
        if requests.waiting >= Requests::MOST {
            return refused("too many requests at the same time");
        }
        let (send, answer) = oneshot::channel();
        let request = Request { text, answer: send };
        if requests.server.send(request).is_err() {
            return refused("the server is gone");
        }
        requests.waiting += 1;
        answer
    };
    let answer = answer.await;
    state.borrow_mut().borrow_mut::<Requests>().waiting -= 1;
    answer.map_err(|_| JsErrorBox::generic("the server did not answer"))
}

extension!(
    host,
    ops = [
        op_equal, op_hash, op_hmac, op_log, op_random, op_request, op_sleep, op_track
    ]
);

pub fn extension() -> Extension {
    let mut extension = host::init();
    extension.middleware_fn = Some(Box::new(|op| {
        if ALLOWED_OPS.contains(&op.name) {
            op
        } else {
            op.disable()
        }
    }));
    extension
}

/// Refuses every import. Apps arrive as a single bundle, which Rust loads from
/// memory as the main module. JS cannot request that kind of load.
pub struct NoImports;

fn refused(specifier: &str) -> JsErrorBox {
    JsErrorBox::type_error(format!("import of \"{specifier}\" is not allowed"))
}

impl ModuleLoader for NoImports {
    fn resolve(&self, specifier: &str, _: &str, kind: ResolutionKind) -> ModuleResolveResponse {
        if matches!(kind, ResolutionKind::MainModule) && specifier == APP_URL {
            return ModuleSpecifier::parse(APP_URL).map_err(JsErrorBox::from_err);
        }
        Err(refused(specifier))
    }

    fn load(
        &self,
        specifier: &ModuleSpecifier,
        _: Option<&ModuleLoadReferrer>,
        _: ModuleLoadOptions,
    ) -> ModuleLoadResponse {
        ModuleLoadResponse::Sync(Err(refused(specifier.as_str())))
    }
}
