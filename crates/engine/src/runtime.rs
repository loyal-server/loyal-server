//! A fresh copy of a loaded app, with limits.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

use deno_core::{JsRuntime, PollEventLoopOptions, RuntimeOptions, scope, v8};
use tokio::sync::mpsc;

use crate::host::{self, Allow, Logs, NoImports, Request, Requests, SharedLogs};
use crate::snapshot::{ALLOWED_GLOBALS, HELD, call, get, items};
use crate::watchdog::Watchdog;
use crate::{AppError, Failure, Limits, MB, buffers};

/// Extra heap allowed once a runtime is being stopped. It must fit the largest
/// single string or array V8 can create, because V8 aborts the whole process
/// when one allocation does not fit.
const UNWIND_ROOM: usize = 4096 * MB;

/// Why a runtime was told to stop. The first reason wins.
#[derive(Default)]
pub(crate) struct StopReason(AtomicU8);

impl StopReason {
    pub const TIME: u8 = 1;
    pub const MEMORY: u8 = 2;

    pub fn set(&self, reason: u8) {
        let _ = (self.0).compare_exchange(0, reason, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn failure(&self) -> Option<Failure> {
        match self.0.load(Ordering::SeqCst) {
            Self::TIME => Some(Failure::Time),
            Self::MEMORY => Some(Failure::Memory),
            _ => None,
        }
    }
}

/// Must be used inside a Tokio runtime, and by one thread. A thread can have one
/// at a time.
pub struct Runtime {
    runtime: JsRuntime,
    app: v8::Global<v8::Value>,
    invoke: v8::Global<v8::Function>,
    logs: SharedLogs,
    limits: Limits,
    allow: Allow,
    values: String,
    isolate: v8::IsolateHandle,
    stop: Arc<StopReason>,
}

impl Runtime {
    pub fn start(snapshot: &'static [u8], limits: Limits) -> Result<Self, Failure> {
        let params = v8::CreateParams::default()
            .heap_limits(0, limits.heap)
            .array_buffer_allocator(buffers::allocator(limits.buffers))
            .allow_atomics_wait(false);
        let mut runtime = JsRuntime::new(RuntimeOptions {
            module_loader: Some(Rc::new(NoImports)),
            extensions: vec![host::extension()],
            startup_snapshot: Some(snapshot),
            create_params: Some(params),
            ..Default::default()
        });
        let stop = Arc::new(StopReason::default());
        let isolate = runtime.v8_isolate().thread_safe_handle();
        {
            let (stop, isolate) = (stop.clone(), isolate.clone());
            runtime.add_near_heap_limit_callback(move |current, _| {
                stop.set(StopReason::MEMORY);
                isolate.terminate_execution();
                current + UNWIND_ROOM
            });
        }
        let logs = SharedLogs::default();
        runtime.op_state().borrow_mut().put(logs.clone());
        let (app, invoke) = unpack(&mut runtime).map_err(Failure::App)?;
        Ok(Self {
            runtime,
            app,
            invoke,
            logs,
            limits,
            allow: Allow::default(),
            values: "null".into(),
            isolate,
            stop,
        })
    }

    /// Replaces the time limit.
    pub fn with_time(mut self, time: Duration) -> Self {
        self.limits.time = time;
        self
    }

    /// A JSON object with the handler's `env`, `settings`, `features` and
    /// `user`, or null.
    pub fn with_values(mut self, values: &str) -> Self {
        self.values = values.into();
        self
    }

    /// Gives the handler a function to ask the server for something.
    pub fn with_requests(mut self, allow: Allow, server: mpsc::UnboundedSender<Request>) -> Self {
        let requests = Requests { server, waiting: 0 };
        self.runtime.op_state().borrow_mut().put(requests);
        self.allow = allow;
        self
    }

    /// Calls the handler of one endpoint with JSON, and returns its JSON result.
    ///
    /// Consumes the runtime, so that nothing one request leaves behind can reach
    /// the next.
    pub async fn call(mut self, endpoint: u32, input: &str) -> (Result<String, Failure>, Logs) {
        let (result, logs, _) = self.attempt(endpoint, input).await;
        (result, logs)
    }

    /// Like `call`, but gives the runtime back if it can take another call. What
    /// the app keeps in its modules is then still there, so this is only for
    /// endpoints that ask for it.
    pub async fn call_and_keep(
        mut self,
        endpoint: u32,
        input: &str,
    ) -> (Result<String, Failure>, Logs, Option<Self>) {
        let (result, logs, is_idle) = self.attempt(endpoint, input).await;
        let is_fine = matches!(result, Ok(_) | Err(Failure::Declared(_)));
        // The next call should not fail for what this one left in memory.
        let mut used = || {
            let statistics = self.runtime.v8_isolate().get_heap_statistics();
            statistics.used_heap_size()
        };
        let can_stay = is_fine && is_idle && used() < self.limits.heap / 2;
        (result, logs, can_stay.then_some(self))
    }

    /// Also returns whether nothing that the handler started is still running.
    async fn attempt(
        &mut self,
        endpoint: u32,
        input: &str,
    ) -> (Result<String, Failure>, Logs, bool) {
        let deadline = Instant::now() + self.limits.time;
        // The watchdog stops code that never yields. The timeout stops code
        // that yields but never finishes.
        let armed = Watchdog::global().arm(deadline, self.isolate.clone(), self.stop.clone());
        let running = async {
            let result = self.run(endpoint, input).await;
            // Otherwise it could go on during someone else's call. This can run
            // app code, so it belongs to this call's time.
            let is_idle = std::future::poll_fn(|context| {
                let options = PollEventLoopOptions::default();
                let state = self.runtime.poll_event_loop(context, options);
                Poll::Ready(matches!(state, Poll::Ready(Ok(()))))
            });
            (result, is_idle.await)
        };
        let result = tokio::time::timeout_at(deadline.into(), running).await;
        drop(armed);
        if result.is_err() {
            self.stop.set(StopReason::TIME);
        }
        // A stop can also make the call end with an error of its own.
        let (result, is_idle) = match (self.stop.failure(), result) {
            (Some(failure), _) => (Err(failure), false),
            (None, Ok(result)) => result,
            (None, Err(_)) => (Err(Failure::Time), false),
        };
        let mut logs = self.logs.take();
        logs.memory = self
            .runtime
            .v8_isolate()
            .get_heap_statistics()
            .used_heap_size();
        (result, logs, is_idle)
    }

    async fn run(&mut self, endpoint: u32, input: &str) -> Result<String, Failure> {
        let arguments = {
            scope!(scope, &mut self.runtime);
            let index = v8::Integer::new_from_unsigned(scope, endpoint);
            let input = v8::String::new(scope, input);
            let input = input.ok_or(AppError::from("the input is too large"));
            let input = input.map_err(Failure::App)?;
            let Allow { fetch, db, any } = self.allow;
            let allow = u32::from(fetch) | u32::from(db) << 1 | u32::from(any) << 2;
            let allow = v8::Integer::new_from_unsigned(scope, allow);
            let values = v8::String::new(scope, &self.values);
            let values = values.ok_or(AppError::from("the settings are too large"));
            let values = values.map_err(Failure::App)?;
            [
                self.app.clone(),
                v8::Global::new(scope, v8::Local::<v8::Value>::from(index)),
                v8::Global::new(scope, v8::Local::<v8::Value>::from(input)),
                v8::Global::new(scope, v8::Local::<v8::Value>::from(allow)),
                v8::Global::new(scope, v8::Local::<v8::Value>::from(values)),
            ]
        };
        let call = self.runtime.call_with_args(&self.invoke, &arguments);
        let output = self
            .runtime
            .with_event_loop_promise(call, PollEventLoopOptions::default())
            .await
            .map_err(|error| Failure::App(error.into()))?;
        scope!(scope, &mut self.runtime);
        let output = v8::Local::new(scope, output);
        if let Ok(declared) = output.try_cast::<v8::Array>() {
            let code = declared.get_index(scope, 0);
            let code = code.map(|code| code.to_rust_string_lossy(scope));
            return Err(Failure::Declared(code.unwrap_or_default()));
        }
        Ok(output.to_rust_string_lossy(scope))
    }
}

type App = (v8::Global<v8::Value>, v8::Global<v8::Function>);

/// Takes back what the snapshot holds, and leaves only what app code may see.
fn unpack(runtime: &mut JsRuntime) -> Result<App, AppError> {
    let held = get(runtime, HELD)?;
    let [app, put_back, invoke] = items(runtime, &held)?;
    let invoke = {
        scope!(scope, runtime);
        let context = scope.get_current_context();
        context.set_allow_generation_from_strings(false);
        let invoke = v8::Local::new(scope, invoke).try_cast::<v8::Function>();
        v8::Global::new(scope, invoke.map_err(|_| "incomplete snapshot")?)
    };
    // What we left there, and what V8 added. The app's own come back after.
    let allowed: Vec<String> = serde_json::from_str(ALLOWED_GLOBALS).expect("is a list of names");
    let mut extra = global_names(runtime)?;
    extra.retain(|name| !allowed.contains(name));
    for name in extra {
        scope!(scope, runtime);
        let key = v8::String::new(scope, &name).expect("is short");
        let global = scope.get_current_context().global(scope);
        if global.delete(scope, key.into()) != Some(true) {
            return Err(format!("cannot remove the global \"{name}\"")
                .as_str()
                .into());
        }
    }
    call(runtime, &put_back, None)?;
    Ok((app, invoke))
}

fn global_names(runtime: &mut JsRuntime) -> Result<Vec<String>, AppError> {
    scope!(scope, runtime);
    let global = scope.get_current_context().global(scope);
    let options = v8::GetPropertyNamesArgsBuilder::new()
        .mode(v8::KeyCollectionMode::OwnOnly)
        .property_filter(v8::PropertyFilter::ALL_PROPERTIES | v8::PropertyFilter::SKIP_SYMBOLS)
        .key_conversion(v8::KeyConversionMode::ConvertToString)
        .build();
    let keys = global
        .get_own_property_names(scope, options)
        .ok_or("unreadable global object")?;
    Ok((0..keys.length())
        .filter_map(|i| Some(keys.get_index(scope, i)?.to_rust_string_lossy(scope)))
        .collect())
}
