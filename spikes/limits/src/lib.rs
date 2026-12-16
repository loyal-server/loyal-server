//! Spike B: time and memory limits around spike A's engine.

pub mod attacks;
mod buffers;
mod watchdog;

use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use deno_core::{JsRuntime, v8};
use serde_json::Value;
use spike_engine::{Call, Engine, HostDb};
use tokio::time::Sleep;
use watchdog::Watchdog;

const MB: usize = 1024 * 1024;

/// Extra heap allowed once a runtime is being stopped. It must fit the largest
/// single string or array V8 can create, because V8 aborts the whole process
/// when one allocation does not fit.
const UNWIND_ROOM: usize = 4096 * MB;

#[derive(Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    pub heap: usize,
    pub buffers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_millis(500),
            heap: 64 * MB,
            buffers: 64 * MB,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Time,
    Memory,
    /// The app's own error. The runtime is still usable.
    App(String),
}

/// Why a runtime was told to stop. The first reason wins.
#[derive(Default)]
pub struct StopReason(AtomicU8);

impl StopReason {
    const TIME: u8 = 1;
    const MEMORY: u8 = 2;

    fn set(&self, reason: u8) {
        let _ = self
            .0
            .compare_exchange(0, reason, Ordering::SeqCst, Ordering::SeqCst);
    }

    fn failure(&self) -> Option<Failure> {
        match self.0.load(Ordering::SeqCst) {
            Self::TIME => Some(Failure::Time),
            Self::MEMORY => Some(Failure::Memory),
            _ => None,
        }
    }
}

/// A runtime with limits. After `Time` or `Memory` it must be dropped: code was
/// cut off at an arbitrary point, so its state cannot be trusted.
pub struct Limited {
    engine: Engine,
    limits: Limits,
    isolate: v8::IsolateHandle,
    stop: Arc<StopReason>,
}

impl Limited {
    pub async fn load(
        bundle: &str,
        snapshot: Option<&'static [u8]>,
        limits: Limits,
    ) -> Result<Self, Failure> {
        Self::load_with(bundle, snapshot, limits, None).await
    }

    pub async fn load_with(
        bundle: &str,
        snapshot: Option<&'static [u8]>,
        limits: Limits,
        db: Option<HostDb>,
    ) -> Result<Self, Failure> {
        Self::limit(limits, db, async |params, prepare| {
            Engine::load_with(bundle, snapshot, Some(params), prepare).await
        })
        .await
    }

    /// Starts an app that is already loaded in its snapshot.
    pub async fn start_app(
        snapshot: &'static [u8],
        limits: Limits,
        db: Option<HostDb>,
    ) -> Result<Self, Failure> {
        Self::limit(limits, db, async |params, prepare| {
            Engine::start_app(snapshot, Some(params), prepare)
        })
        .await
    }

    async fn limit(
        limits: Limits,
        db: Option<HostDb>,
        load: impl AsyncFnOnce(
            v8::CreateParams,
            Box<dyn FnOnce(&mut JsRuntime) + '_>,
        ) -> Result<Engine, spike_engine::Error>,
    ) -> Result<Self, Failure> {
        let stop = Arc::new(StopReason::default());
        let params = v8::CreateParams::default()
            .heap_limits(0, limits.heap)
            .array_buffer_allocator(buffers::allocator(limits.buffers))
            .allow_atomics_wait(false);

        let mut isolate = None;
        let mut armed = None;
        let deadline = Instant::now() + limits.time;
        let prepare = Box::new(|runtime: &mut JsRuntime| {
            if let Some(db) = db {
                runtime.op_state().borrow_mut().put(db);
            }
            let handle = runtime.v8_isolate().thread_safe_handle();
            armed = Some(Watchdog::global().arm(deadline, handle.clone(), stop.clone()));
            isolate = Some(handle.clone());
            let stop = stop.clone();
            runtime.add_near_heap_limit_callback(move |current, _| {
                stop.set(StopReason::MEMORY);
                handle.terminate_execution();
                current + UNWIND_ROOM
            });
        });
        let loaded = tokio::time::timeout_at(deadline.into(), load(params, prepare)).await;
        drop(armed);
        let engine = finish(loaded, &stop)?;
        Ok(Self {
            engine,
            limits,
            isolate: isolate.expect("prepare ran"),
            stop,
        })
    }

    pub async fn call(&mut self, input: &Value) -> Result<Value, Failure> {
        let output = self.call_text(&input.to_string()).await?;
        serde_json::from_str(&output).map_err(|error| Failure::App(error.to_string()))
    }

    pub async fn call_text(&mut self, input: &str) -> Result<String, Failure> {
        let deadline = Instant::now() + self.limits.time;
        // The watchdog stops code that never yields. The timeout stops code
        // that yields but never finishes.
        let armed = Watchdog::global().arm(deadline, self.isolate.clone(), self.stop.clone());
        let called = tokio::time::timeout_at(deadline.into(), self.engine.call_text(input)).await;
        drop(armed);
        finish(called, &self.stop)
    }

    /// Runs up to `most` overlapping calls until one breaks the runtime or
    /// there is no more work. Each uninterrupted stretch of JS gets the full
    /// time limit, and so does each call as a whole.
    pub async fn serve<J>(
        &mut self,
        most: usize,
        mut next: impl FnMut(&mut Context) -> Poll<Option<(J, String)>>,
        mut done: impl FnMut(J, Result<String, Failure>),
    ) {
        let mut calls: Vec<(Option<J>, Call, Pin<Box<Sleep>>)> = Vec::new();
        let mut open = true;
        poll_fn(|cx| {
            let deadline = Instant::now() + self.limits.time;
            let armed = Watchdog::global().arm(deadline, self.isolate.clone(), self.stop.clone());
            let mut broken = None;
            loop {
                let mut progress = false;
                while open && calls.len() < most {
                    match next(cx) {
                        Poll::Ready(Some((job, input))) => match self.engine.start(&input) {
                            Ok(call) => {
                                let limit = Box::pin(tokio::time::sleep(self.limits.time));
                                calls.push((Some(job), call, limit));
                                progress = true;
                            }
                            Err(error) => done(job, Err(Failure::App(error.to_string()))),
                        },
                        Poll::Ready(None) => open = false,
                        Poll::Pending => break,
                    }
                }
                if let Poll::Ready(Err(error)) = self.engine.poll_event_loop(cx) {
                    // Background errors cannot be tied to one call.
                    broken = Some(Failure::App(error.to_string()));
                }
                let engine = &mut self.engine;
                let stopped = self.stop.failure().is_some();
                calls.retain_mut(|(job, call, limit)| {
                    if stopped {
                        return true;
                    }
                    if let Poll::Ready(result) = call.as_mut().poll(cx) {
                        let result = result.map(|value| engine.text(&value));
                        let result = result.map_err(|error| Failure::App(error.to_string()));
                        done(job.take().expect("finishes once"), result);
                        progress = true;
                        return false;
                    }
                    if limit.as_mut().poll(cx).is_ready() {
                        broken = Some(Failure::Time);
                    }
                    true
                });
                if let Some(failure) = self.stop.failure().or(broken.take()) {
                    drop(armed);
                    for (job, ..) in calls.drain(..) {
                        let failure = match &failure {
                            Failure::App(text) => Failure::App(text.clone()),
                            Failure::Time => Failure::Time,
                            Failure::Memory => Failure::Memory,
                        };
                        done(job.expect("still running"), Err(failure));
                    }
                    return Poll::Ready(());
                }
                if !progress {
                    break;
                }
            }
            drop(armed);
            if !open && calls.is_empty() {
                return Poll::Ready(());
            }
            Poll::Pending
        })
        .await;
    }
}

fn finish<T>(
    result: Result<Result<T, spike_engine::Error>, tokio::time::error::Elapsed>,
    stop: &StopReason,
) -> Result<T, Failure> {
    if result.is_err() {
        stop.set(StopReason::TIME);
    }
    // Checked even on success: a late stop still leaves the runtime unusable.
    if let Some(failure) = stop.failure() {
        return Err(failure);
    }
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(Failure::App(error.to_string())),
        Err(_) => Err(Failure::Time),
    }
}
