//! Runs apps the way the server does: loaded in one process, used in another.
//! The processes are this test program, started again to run only `child`.
#![allow(dead_code, reason = "each test binary uses part of this")]

pub mod attacks;

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use engine::{Failure, Limits, Logs, Runtime, make_snapshot};
use serde_json::{Value, json};

const TASK: &str = "ENGINE_TEST_TASK";

pub struct App {
    folder: PathBuf,
    pub description: Value,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn folder() -> PathBuf {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let id = COUNT.fetch_add(1, Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("engine-{}-{id}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// `None` if it had to be killed.
fn start(task: &Value, limit: Duration) -> Option<Output> {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "common::child", "--ignored", "--nocapture"])
        .env(TASK, task.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Some(child.wait_with_output().unwrap())
}

impl App {
    /// `endpoints` is the text of an array of endpoints.
    pub fn new(top_level: &str, endpoints: &str) -> Result<Self, String> {
        Self::load(&format!(
            "{top_level}\nexport default {{ config: {{}}, endpoints: {endpoints}.map((e, i) => [`${{i}}.js`, e]) }};"
        ))
    }

    pub fn load(code: &str) -> Result<Self, String> {
        let folder = folder();
        let mut app = Self {
            folder: folder.clone(),
            description: Value::Null,
        };
        std::fs::write(folder.join("app.js"), code).unwrap();
        let output = start(&json!({ "load": folder }), Duration::from_secs(20)).ok_or("killed")?;
        let Ok(text) = std::fs::read_to_string(folder.join("result.json")) else {
            return Err(format!(
                "crashed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        };
        let result: Result<String, String> = serde_json::from_str(&text).unwrap();
        app.description = serde_json::from_str(&result?).unwrap();
        Ok(app)
    }

    /// One call, as text: "returned: ..." or why it failed.
    pub fn call(&self, endpoint: u32, input: Value) -> String {
        self.calls(&[(endpoint, input)]).remove(0)
    }

    /// Each in a fresh runtime, one after the other in one process.
    pub fn calls(&self, calls: &[(u32, Value)]) -> Vec<String> {
        let task = json!({ "use": self.folder, "calls": calls });
        let output = start(&task, Duration::from_secs(60)).expect("should not hang");
        let file = self.folder.join("results.json");
        let Ok(text) = std::fs::read_to_string(&file) else {
            panic!("crashed: {}", String::from_utf8_lossy(&output.stderr));
        };
        std::fs::remove_file(file).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// One after the other, each in the runtime of the one before if that could be
    /// kept. Adds whether it was.
    pub fn calls_in_one(&self, calls: &[(u32, Value)]) -> Vec<String> {
        let task = json!({ "use": self.folder, "calls": calls, "keep": true });
        start(&task, Duration::from_secs(60)).expect("should not hang");
        let text = std::fs::read_to_string(self.folder.join("results.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// `None` if it had to be killed, otherwise whether all went as expected.
    pub fn attack(&self, names: &[&str], limit: Duration) -> Option<Result<(), String>> {
        let output = start(&json!({ "attack": self.folder, "names": names }), limit)?;
        Some(match output.status.success() {
            true => Ok(()),
            false => Err(String::from_utf8_lossy(&output.stderr).into()),
        })
    }
}

/// Runs one handler body.
pub fn run(body: &str) -> String {
    match App::new(
        "",
        &format!("[{{ async handler({{ input, log, sleep }}) {{ {body} }} }}]"),
    ) {
        Ok(app) => app.call(0, json!({})),
        Err(error) => format!("load failed: {error}"),
    }
}

fn describe((result, logs): (Result<String, Failure>, Logs)) -> String {
    let mut text = match result {
        Ok(output) => format!("returned: {output}"),
        Err(Failure::App(error)) => format!("threw: {error}"),
        Err(Failure::Declared(code)) => format!("declared: {code}"),
        Err(limit) => format!("stopped: {limit:?}"),
    };
    for line in logs.lines.iter().take(10) {
        let level = ["debug", "log", "warn", "error"][line.level as usize];
        text += &format!("\n{level}: {}", line.text);
    }
    if logs.dropped > 0 {
        text += &format!("\nkept {}, dropped {}", logs.lines.len(), logs.dropped);
    }
    text
}

pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut tokio = tokio::runtime::Builder::new_current_thread();
    tokio.enable_all().build().unwrap().block_on(future)
}

/// Not a test. Does one task in a process of its own.
#[test]
#[ignore = "started by the other tests"]
fn child() {
    let Ok(task) = std::env::var(TASK) else {
        return;
    };
    let task: Value = serde_json::from_str(&task).unwrap();
    let folder = |key: &str| task[key].as_str().map(PathBuf::from);
    let snapshot = |folder: &PathBuf| -> &'static [u8] {
        Box::leak(std::fs::read(folder.join("app.snapshot")).unwrap().into())
    };
    if let Some(folder) = folder("load") {
        let code = std::fs::read_to_string(folder.join("app.js")).unwrap();
        let result = make_snapshot(code).map_err(|error| error.to_string());
        let result = result.map(|loaded| {
            std::fs::write(folder.join("app.snapshot"), loaded.snapshot).unwrap();
            loaded.description
        });
        let text = serde_json::to_string(&result).unwrap();
        std::fs::write(folder.join("result.json"), text).unwrap();
    } else if let Some(folder) = folder("use") {
        let snapshot = snapshot(&folder);
        let calls: Vec<(u32, Value)> = serde_json::from_value(task["calls"].clone()).unwrap();
        let results: Vec<String> = block_on(async {
            let mut results = Vec::new();
            let mut kept: Option<Runtime> = None;
            for (endpoint, input) in calls {
                let start = || Runtime::start(snapshot, Limits::default()).unwrap();
                let runtime = kept.take().unwrap_or_else(start);
                if task["keep"] == true {
                    let input = input.to_string();
                    let (result, logs, runtime) = runtime.call_and_keep(endpoint, &input).await;
                    let word = if runtime.is_some() {
                        "kept"
                    } else {
                        "not kept"
                    };
                    results.push(format!("{} ({word})", describe((result, logs))));
                    kept = runtime;
                    continue;
                }
                results.push(describe(runtime.call(endpoint, &input.to_string()).await));
            }
            results
        });
        std::fs::write(
            folder.join("results.json"),
            serde_json::to_string(&results).unwrap(),
        )
        .unwrap();
    } else if let Some(folder) = folder("attack") {
        let names: Vec<String> = serde_json::from_value(task["names"].clone()).unwrap();
        attacks::run(snapshot(&folder), &names);
    }
}
