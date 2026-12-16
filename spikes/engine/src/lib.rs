//! Spike A: one endpoint on `deno_core`, with only our own host functions.

use std::cell::RefCell;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use deno_core::error::JsError;
use deno_core::snapshot::{CreateSnapshotOptions, create_snapshot};
use deno_core::{
    Extension, JsRuntime, ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader,
    ModuleResolveResponse, ModuleSpecifier, OpState, PollEventLoopOptions, ResolutionKind,
    RuntimeOptions, extension, op2, v8,
};
use deno_error::JsErrorBox;

mod app_snapshot;
pub use app_snapshot::build_app_snapshot;

pub const ALLOWED_GLOBALS: &str = include_str!("js/allowed_globals.json");
const HARDEN: &str = include_str!("js/harden.js");

/// Every operation left working. All others, including most of those
/// `deno_core` registers for itself, are disabled.
const ALLOWED_OPS: &[&str] = &[
    "op_db",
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

pub type Logs = Rc<RefCell<LogBuffer>>;

/// Log lines kept for one runtime. Past the limit, lines are dropped and
/// counted, so logging cannot use up the server's memory.
#[derive(Default)]
pub struct LogBuffer {
    pub lines: Vec<String>,
    pub dropped: u64,
    bytes: usize,
}

impl LogBuffer {
    const MAX_BYTES: usize = 1024 * 1024;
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

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
pub type Error = Box<dyn std::error::Error>;

#[op2(fast)]
fn op_log(state: &mut OpState, #[string] message: String) {
    state.borrow::<Logs>().borrow_mut().push(message);
}

#[op2]
async fn op_sleep(#[smi] ms: u32) {
    tokio::time::sleep(Duration::from_millis(ms.into())).await;
}

/// How app code reaches the database. Takes and returns JSON, so the same call
/// works inside this process or across a socket.
pub type HostDb = Rc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<String, String>>>>>;

#[op2]
#[string]
async fn op_db(
    state: Rc<RefCell<OpState>>,
    #[string] request: String,
) -> Result<String, JsErrorBox> {
    let db = state.borrow().try_borrow::<HostDb>().cloned();
    let db = db.ok_or_else(|| JsErrorBox::generic("no database"))?;
    db(request).await.map_err(JsErrorBox::generic)
}

extension!(spike_host, ops = [op_db, op_log, op_sleep]);

pub fn host_extension() -> Extension {
    let mut ext = spike_host::init();
    ext.middleware_fn = Some(Box::new(|op| {
        if ALLOWED_OPS.contains(&op.name) {
            op
        } else {
            op.disable()
        }
    }));
    ext
}

const ENTRY: &str = "app:///endpoint.js";

/// Refuses every import. Apps arrive as a single bundle, which Rust loads from
/// memory as the main module. JS cannot request that kind of load.
struct NoImports;

fn refused(specifier: &str) -> JsErrorBox {
    JsErrorBox::type_error(format!("import of \"{specifier}\" is not allowed"))
}

impl ModuleLoader for NoImports {
    fn resolve(&self, specifier: &str, _: &str, kind: ResolutionKind) -> ModuleResolveResponse {
        if matches!(kind, ResolutionKind::MainModule) && specifier == ENTRY {
            return ModuleSpecifier::parse(ENTRY).map_err(JsErrorBox::from_err);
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

type Loaded = (v8::Global<v8::Function>, v8::Global<v8::Value>);

/// Returns the function that calls an endpoint, and the endpoint.
async fn lock_down_and_load(runtime: &mut JsRuntime, bundle: String) -> Result<Loaded, Error> {
    let source = format!("{}({ALLOWED_GLOBALS})", HARDEN.trim_end());
    let invoke = runtime.execute_script("host:harden", source)?;
    let invoke = {
        deno_core::scope!(scope, runtime);
        // Also blocks `new Function` and the async/generator constructors.
        scope
            .get_current_context()
            .set_allow_generation_from_strings(false);
        let local = v8::Local::new(scope, invoke).try_cast::<v8::Function>()?;
        v8::Global::new(scope, local)
    };

    let specifier = ModuleSpecifier::parse(ENTRY)?;
    let id = runtime
        .load_main_es_module_from_code(&specifier, bundle)
        .await?;
    let evaluated = runtime.mod_evaluate(id);
    runtime
        .run_event_loop(PollEventLoopOptions::default())
        .await?;
    evaluated.await?;

    let namespace = runtime.get_module_namespace(id)?;
    let endpoint = {
        deno_core::scope!(scope, runtime);
        let key = v8::String::new(scope, "default").unwrap();
        let namespace = v8::Local::new(scope, namespace);
        let value = namespace
            .get(scope, key.into())
            .ok_or("no default export")?;
        v8::Global::new(scope, value)
    };
    Ok((invoke, endpoint))
}

pub struct Engine {
    runtime: JsRuntime,
    invoke: v8::Global<v8::Function>,
    endpoint: v8::Global<v8::Value>,
    pub logs: Logs,
}

impl Engine {
    /// Starts a runtime, locks it down, then loads the bundled endpoint.
    pub async fn load(bundle: &str, snapshot: Option<&'static [u8]>) -> Result<Self, Error> {
        Self::load_with(bundle, snapshot, None, |_| {}).await
    }

    /// Like `load`, with V8 memory settings and a chance to install limits
    /// before any app code runs. Loading runs app code too.
    pub async fn load_with(
        bundle: &str,
        snapshot: Option<&'static [u8]>,
        create_params: Option<v8::CreateParams>,
        prepare: impl FnOnce(&mut JsRuntime),
    ) -> Result<Self, Error> {
        let mut runtime = JsRuntime::new(RuntimeOptions {
            module_loader: Some(Rc::new(NoImports)),
            extensions: vec![host_extension()],
            startup_snapshot: snapshot,
            create_params,
            ..Default::default()
        });
        prepare(&mut runtime);
        let logs = Logs::default();
        runtime.op_state().borrow_mut().put(logs.clone());

        let (invoke, endpoint) = lock_down_and_load(&mut runtime, bundle.to_string()).await?;
        Ok(Self {
            runtime,
            invoke,
            endpoint,
            logs,
        })
    }

    /// Calls the handler with JSON and returns its JSON result.
    pub async fn call(&mut self, input: &serde_json::Value) -> Result<serde_json::Value, Error> {
        Ok(serde_json::from_str(
            &self.call_text(&input.to_string()).await?,
        )?)
    }

    pub async fn call_text(&mut self, input: &str) -> Result<String, Error> {
        let call = self.start(input)?;
        let output = self
            .runtime
            .with_event_loop_promise(call, PollEventLoopOptions::default())
            .await?;
        Ok(self.text(&output))
    }

    /// Starts a call without waiting for it, so several can overlap. The caller
    /// must keep polling the event loop.
    pub fn start(&mut self, input: &str) -> Result<Call, Error> {
        let input = {
            deno_core::scope!(scope, &mut self.runtime);
            let text = v8::String::new(scope, input).ok_or("input too large")?;
            v8::Global::new(scope, v8::Local::<v8::Value>::from(text))
        };
        let args = [self.endpoint.clone(), input];
        Ok(Box::pin(self.runtime.call_with_args(&self.invoke, &args)))
    }

    pub fn poll_event_loop(&mut self, cx: &mut Context) -> Poll<Result<(), Error>> {
        self.runtime
            .poll_event_loop(cx, PollEventLoopOptions::default())
            .map_err(Error::from)
    }

    pub fn text(&mut self, value: &v8::Global<v8::Value>) -> String {
        deno_core::scope!(scope, &mut self.runtime);
        v8::Local::new(scope, value).to_rust_string_lossy(scope)
    }
}

pub type Call = Pin<Box<dyn Future<Output = Result<v8::Global<v8::Value>, Box<JsError>>>>>;

/// V8 reads `/dev/urandom` for every runtime, and quietly uses the clock
/// instead if it cannot. Call this first in a process that has no file access.
pub fn use_system_entropy() {
    v8::V8::set_entropy_source(|buffer| getrandom::fill(buffer).is_ok());
}

/// Snapshot holding `deno_core`'s own startup work. Hardening still runs after
/// it loads, so there is one code path to review.
///
/// Call this in a process of its own. V8 aborts if one process both builds a
/// snapshot and starts a runtime without one.
pub fn build_snapshot() -> Result<Box<[u8]>, Error> {
    let options = CreateSnapshotOptions {
        cargo_manifest_dir: env!("CARGO_MANIFEST_DIR"),
        startup_snapshot: None,
        skip_op_registration: false,
        extensions: vec![host_extension()],
        extension_transpiler: None,
        with_runtime_cb: None,
    };
    Ok(create_snapshot(options, None)?.output)
}
