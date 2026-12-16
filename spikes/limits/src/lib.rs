//! Spike B: time and memory limits around spike A's engine.

pub mod attacks;
mod buffers;
mod watchdog;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use deno_core::v8;
use serde_json::Value;
use spike_engine::Engine;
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
        let stop = Arc::new(StopReason::default());
        let params = v8::CreateParams::default()
            .heap_limits(0, limits.heap)
            .array_buffer_allocator(buffers::allocator(limits.buffers))
            .allow_atomics_wait(false);

        let mut isolate = None;
        let mut armed = None;
        let deadline = Instant::now() + limits.time;
        let loading = Engine::load_with(bundle, snapshot, Some(params), |runtime| {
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
        let loaded = tokio::time::timeout_at(deadline.into(), loading).await;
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
        let deadline = Instant::now() + self.limits.time;
        // The watchdog stops code that never yields. The timeout stops code
        // that yields but never finishes.
        let armed = Watchdog::global().arm(deadline, self.isolate.clone(), self.stop.clone());
        let called = tokio::time::timeout_at(deadline.into(), self.engine.call(input)).await;
        drop(armed);
        finish(called, &self.stop)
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
