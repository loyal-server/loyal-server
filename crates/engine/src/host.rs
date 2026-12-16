//! The functions written in Rust that app code can reach, through `setup.js`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use deno_core::{
    Extension, ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader,
    ModuleResolveResponse, ModuleSpecifier, OpState, ResolutionKind, extension, op2,
};
use deno_error::JsErrorBox;

use crate::APP_URL;

/// Every operation left working. All others, including most of those
/// `deno_core` registers for itself, are disabled.
const ALLOWED_OPS: &[&str] = &[
    "op_log",
    "op_sleep",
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
    pub lines: Vec<String>,
    pub dropped: u64,
    bytes: usize,
}

impl Logs {
    const MAX_BYTES: usize = 256 * 1024;
    /// Counted per line, so a flood of empty lines is limited too.
    const LINE_COST: usize = 64;

    fn push(&mut self, line: String) {
        let cost = line.len() + Self::LINE_COST;
        if self.bytes + cost > Self::MAX_BYTES {
            self.dropped += 1;
            return;
        }
        self.bytes += cost;
        self.lines.push(line);
    }
}

pub type SharedLogs = Rc<RefCell<Logs>>;

#[op2(fast)]
fn op_log(state: &mut OpState, #[string] line: String) {
    state.borrow::<SharedLogs>().borrow_mut().push(line);
}

#[op2]
async fn op_sleep(#[smi] ms: u32) {
    tokio::time::sleep(Duration::from_millis(ms.into())).await;
}

extension!(host, ops = [op_log, op_sleep]);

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
