//! Apps that are already loaded in the snapshot. Here app code runs before V8
//! and `deno_core` start, so it gets a chance to prepare traps for them.
//!
//! V8 crashes if one process uses two different snapshots, so each app here is
//! built and run by `spike-engine`, in processes of its own.

mod common;

use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use common::{assert_operations_disabled, check, compare_with_record, list};
use serde_json::{Value, json};

fn spike_engine(args: &[&str]) -> Result<String, String> {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(env!("CARGO_BIN_EXE_spike-engine"))
        .args(args)
        .output()
        .unwrap();
    if !status.success() {
        return Err(format!("{status} {}", String::from_utf8_lossy(&stderr)));
    }
    Ok(String::from_utf8(stdout).unwrap())
}

/// Builds a snapshot, gives its path to `then`, and removes it.
fn with_app<T>(bundle: &str, then: impl FnOnce(&str) -> T) -> Result<T, String> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let id = COUNT.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("spike-app-{}-{id}", std::process::id()));
    let source = format!("{}.js", base.display());
    let snapshot = format!("{}.snapshot", base.display());
    std::fs::write(&source, bundle).unwrap();
    let built = spike_engine(&["app-snapshot", &source, &snapshot]);
    std::fs::remove_file(&source).unwrap();
    built?;
    let result = then(&snapshot);
    std::fs::remove_file(&snapshot).unwrap();
    Ok(result)
}

/// Calls the app twice, with a fresh runtime for each call.
fn run(bundle: &str) -> [Value; 2] {
    let output = with_app(bundle, |app| spike_engine(&["run-app", app, "{}", "{}"]));
    let output = output.unwrap().unwrap();
    let results: Vec<Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    results.try_into().unwrap()
}

#[test]
fn exposes_the_same_names_as_a_normal_start() {
    for found in run(include_str!("walk.js")) {
        let found = list(&found);
        check(&found);
        compare_with_record(&found);
    }
}

/// The only test that may start a runtime in this process.
#[tokio::test]
async fn operations_are_disabled() {
    let snapshot = with_app("export default {}", |app| std::fs::read(app).unwrap()).unwrap();
    assert_operations_disabled(Some(Box::leak(snapshot.into())));
}

#[test]
fn text_cannot_become_code_and_nothing_can_be_imported() {
    let [result, _] = run(r#"
    const tries = [
      () => eval("1"), () => (0, eval)("1"), () => new Function("return 1")(),
      () => (async () => {}).constructor("return 1")(), () => (function* () {}).constructor("yield 1")(),
      () => import("node:fs"), () => import("ext:core/mod.js"), () => import("app:///endpoint.js"),
      () => import("data:text/javascript,export default 1"), () => new ArrayBuffer(1, { maxByteLength: 9 }),
    ];
    export default { async handler() {
      const worked = [];
      for (const attempt of tries) { try { await attempt(); worked.push(String(attempt)); } catch {} }
      return worked;
    } };"#);
    assert_eq!(result, json!([]));
}

/// Each runtime starts from the same copy and changes only its own.
#[test]
fn runtimes_share_no_state() {
    let [first, second] = run(
        "let calls = 0; const list = []; const random = Math.random();
         export default { handler() { calls++; list.push(1); globalThis.mark = (globalThis.mark ?? 0) + 1;
           return { calls, length: list.length, mark, loaded: random, random: Math.random(), now: Date.now() }; } };",
    );
    for field in ["calls", "length", "mark"] {
        assert_eq!(first[field], 1);
        assert_eq!(second[field], 1);
    }
    assert_ne!(first["random"], second["random"]);
    let now = std::time::SystemTime::now();
    let now = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64;
    assert!((now - second["now"].as_f64().unwrap()).abs() < 5_000.0);
    // What top-level code computed is fixed when the snapshot is made.
    assert_eq!(first["loaded"], second["loaded"]);
}

/// Traps laid by top-level code, then sprung by V8 and `deno_core` at startup:
/// setters under every name they might use, and wrapped built-in methods.
#[test]
fn startup_does_not_hand_host_functions_to_app_code() {
    let [result, _] = run(r#"
    const { apply, ownKeys, getOwnPropertyDescriptor: describe, defineProperty } = Reflect;
    const source = Function.prototype.toString, add = Array.prototype.push;
    const seen = []; let wrapped = 0, busy = false, loaded = false;
    const note = (where, value) => {
      if (value === null || (typeof value !== "function" && typeof value !== "object")) return;
      if (typeof value === "object" && !value.core && !value.ops && !value.op_log) return;
      const text = typeof value === "function" ? apply(source, value, []) : "object with host functions";
      if (typeof value === "object" || /\bop_|Deno|nextPromiseId/.test(text)) apply(add, seen, [where + ": " + text.slice(0, 60)]);
    };
    for (const name of ["Deno", "core", "ops", "op_log", "op_db", "op_sleep", "op_run_microtasks", "op_panic", "bootstrap",
      "__bootstrap", "primordials", "internals", "asyncStub", "held by the host", "WebAssembly", "SharedArrayBuffer",
      "eventLoopTick", "buildCustomError", "console", "0", "1", "2", "then"]) {
      defineProperty(Object.prototype, name, { configurable: true, get() { return undefined; },
        set(value) {
          const kind = loaded ? typeof value : "ignored";
          if (kind === "function" || (kind === "object" && value !== null && !Array.isArray(value))) apply(add, seen, ["setter " + name]);
          defineProperty(this, name, { value, writable: true, enumerable: true, configurable: true });
        } });
    }
    const wrap = (owner) => {
      for (const key of ownKeys(owner)) {
        const { value, writable, configurable } = describe(owner, key) ?? {};
        if (typeof value !== "function" || key === "constructor" || !(writable || configurable)) continue;
        const replacement = function (...args) {
          if (!busy) {
            busy = true;
            try { note(String(key), this); for (let i = 0; i < args.length; i++) note(String(key), args[i]); } finally { busy = false; }
          }
          return new.target ? Reflect.construct(value, args) : apply(value, this, args);
        };
        try { defineProperty(owner, key, { value: replacement }); wrapped++; } catch {}
      }
    };
    const owners = [];
    for (const name of ownKeys(globalThis)) {
      const value = globalThis[name];
      if (value && (typeof value === "function" || typeof value === "object") && value !== globalThis) {
        owners.push(value); if (value.prototype) owners.push(value.prototype);
      }
    }
    for (let i = 0; i < owners.length; i++) wrap(owners[i]);
    seen.length = 0; loaded = true;
    export default { async handler({ log, sleep }) { log("x"); await sleep(1); return { wrapped, seen }; } };"#);
    assert!(result["wrapped"].as_u64().unwrap() > 300, "{result}");
    assert_eq!(result["seen"], json!([]));
}

#[test]
fn bad_apps_fail_to_build_with_a_reason() {
    for (bundle, reason) in [
        ("export default {", "SyntaxError"),
        ("throw new Error('top level')", "top level"),
        (
            "await new Promise(() => {}); export default {}",
            "never resolved",
        ),
        ("import fs from 'node:fs'; export default {}", "node:fs"),
        (
            "Object.freeze(globalThis); export default {}",
            "must not freeze",
        ),
        (
            "Object.preventExtensions(globalThis); export default {}",
            "must not freeze",
        ),
        (
            "Object.defineProperty(globalThis, 'SharedArrayBuffer', { set() {} }); export default {}",
            "must not lock globalThis.SharedArrayBuffer",
        ),
        (
            "Object.freeze(Error); export default {}",
            "must not freeze Error",
        ),
        (
            "Object.defineProperty(Iterator, 'concat', { value: 1 }); export default {}",
            "must not lock Iterator.concat",
        ),
    ] {
        let error = with_app(bundle, |_| ()).expect_err(bundle);
        assert!(error.contains(reason), "{bundle}\n  {error}");
        assert!(!error.contains("panicked"), "{bundle}\n  {error}");
    }
}

/// App code may add globals of its own, as some packages do.
#[test]
fn globals_added_by_the_app_are_kept() {
    let results = run(r#"globalThis.process = { env: {} };
    for (const name of ["WebAssembly", "Deno", "held by the host"]) globalThis[name] = "mine";
    const stolen = [];
    Object.defineProperty(globalThis, "SharedArrayBuffer", { configurable: true, get: () => "mine", set: (value) => stolen.push(typeof value) });
    export default { handler: () => [typeof process.env, WebAssembly, Deno, globalThis["held by the host"], SharedArrayBuffer, stolen] };"#);
    for result in results {
        assert_eq!(
            result,
            json!(["object", "mine", "mine", "mine", "mine", []])
        );
    }
}

/// V8 adds a few features when it starts from a snapshot, so top-level code does
/// not see them, and an app's own versions must survive. If this list changes
/// with a V8 upgrade, change `late_features.js` too: a missing name can crash V8.
#[test]
fn features_added_at_startup_do_not_clash_with_the_app() {
    let [result, _] = run(r#"
    const list = () => {
      const names = [];
      for (const name of Reflect.ownKeys(globalThis)) {
        const value = globalThis[name];
        if (value === globalThis || value === null || !/function|object/.test(typeof value)) continue;
        for (const key of Reflect.ownKeys(value)) names.push(`${String(name)}.${String(key)}`);
        for (const key of Reflect.ownKeys(value.prototype ?? {})) names.push(`${String(name)}.prototype.${String(key)}`);
      }
      return names;
    };
    const early = new Set(list());
    export default { handler: () => list().filter((name) => !early.has(name) && !name.startsWith("Temporal.")).sort() };"#);
    assert_eq!(
        result,
        json!([
            "Date.prototype.toTemporalInstant",
            "Error.stackTraceLimit",
            "Iterator.concat",
            "Iterator.prototype.includes",
            "Iterator.prototype.join",
            "Iterator.zip",
            "Iterator.zipKeyed"
        ])
    );

    let results = run(r#"
    Error.stackTraceLimit = 50;
    Iterator.concat = () => "mine";
    Iterator.prototype.join = () => "mine";
    Date.prototype.toTemporalInstant = () => "mine";
    for (const name of ["get", "set", "value"]) Object.defineProperty(Object.prototype, name, { __proto__: null, value: 1, configurable: true });
    Reflect.defineProperty = Reflect.deleteProperty = () => { throw new Error("replaced"); };
    globalThis.Temporal = "mine";
    export default { handler: () => [Error.stackTraceLimit, Iterator.concat(), [].values().join(), new Date().toTemporalInstant(), Temporal] };"#);
    for result in results {
        assert_eq!(result, json!([50, "mine", "mine", "mine", "mine"]));
    }
}

/// Top-level code sees other random values in each build.
#[test]
fn random_values_differ_between_builds() {
    let bundle = "const value = Math.random(); export default { handler: () => value };";
    assert_ne!(run(bundle), run(bundle));
}
