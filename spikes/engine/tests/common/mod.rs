#![allow(dead_code, reason = "each test binary uses part of this")]

use std::collections::BTreeSet;

use deno_core::{JsRuntime, RuntimeOptions, v8};
use spike_engine::{ALLOWED_GLOBALS, Engine, host_extension};

pub async fn reachable(snapshot: Option<&'static [u8]>) -> Vec<(String, Option<bool>)> {
    let mut engine = Engine::load(include_str!("../walk.js"), snapshot)
        .await
        .unwrap();
    list(&engine.call(&serde_json::json!({})).await.unwrap())
}

/// Reads what `walk.js` returned.
pub fn list(found: &serde_json::Value) -> Vec<(String, Option<bool>)> {
    let entry = |e: &serde_json::Value| {
        (
            e["path"].as_str().unwrap().to_string(),
            e["native"].as_bool(),
        )
    };
    found.as_array().unwrap().iter().map(entry).collect()
}

/// The functions written in JS, not built into V8, that app code may hold.
const HOST_FUNCTIONS: &[&str] = &[
    "globalThis.console.log",
    "globalThis.queueMicrotask",
    "context.log",
    "context.db.all",
    "context.sleep",
];

pub fn check(found: &[(String, Option<bool>)]) {
    let allowed: BTreeSet<String> = serde_json::from_str(ALLOWED_GLOBALS).unwrap();
    for (path, native) in found {
        if let Some(rest) = path.strip_prefix("globalThis.") {
            let name = rest.split(['.', '[', '<']).next().unwrap();
            assert!(
                allowed.contains(name) || name == "__proto__",
                "unexpected global: {path}"
            );
        }
        if *native == Some(false) {
            assert!(
                HOST_FUNCTIONS.contains(&path.as_str()),
                "unexpected JS function: {path}"
            );
        }
        for word in ["op_", "Deno", "__bootstrap", "primordials", "__infra"] {
            assert!(!path.contains(word), "host internals reachable: {path}");
        }
    }
}

/// Any change to this file is a change to the attack surface, for example after
/// a V8 upgrade. Review the diff, then run with UPDATE_SURFACE=1.
pub fn compare_with_record(found: &[(String, Option<bool>)]) {
    let record = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/surface.txt");
    let mut paths: Vec<&str> = found.iter().map(|(path, _)| path.as_str()).collect();
    paths.sort();
    let current = paths.join("\n") + "\n";
    if std::env::var_os("UPDATE_SURFACE").is_some() {
        std::fs::write(record, &current).unwrap();
    }
    let recorded = std::fs::read_to_string(record).unwrap_or_default();
    let (old, new): (BTreeSet<_>, BTreeSet<_>) =
        (recorded.lines().collect(), current.lines().collect());
    assert!(
        old == new,
        "surface changed\nadded: {:#?}\nremoved: {:#?}",
        new.difference(&old).collect::<Vec<_>>(),
        old.difference(&new).collect::<Vec<_>>()
    );
}

pub fn assert_operations_disabled(snapshot: Option<&'static [u8]>) {
    let mut runtime = JsRuntime::new(RuntimeOptions {
        extensions: vec![host_extension()],
        startup_snapshot: snapshot,
        ..Default::default()
    });
    for call in [
        "op_panic('crash')",
        "op_eval_context('1', 'app:///x.js')",
        "op_resources()",
        "op_import_sync('file:///etc/passwd')",
        "op_print('x', false)",
    ] {
        // Repeat so V8 optimizes the call. Disabled operations throw at first, but
        // become silent no-ops once optimized.
        let script = format!(
            "(() => {{ const {{ ops }} = Deno.core; let got;
        for (let i = 0; i < 1e5; i++) {{ try {{ got ??= ops.{call}; }} catch {{}} }}
        return typeof ops.{} === 'function' && got === undefined; }})()",
            call.split('(').next().unwrap()
        );
        let value = runtime.execute_script("app:///probe.js", script).unwrap();
        deno_core::scope!(scope, &mut runtime);
        assert!(
            v8::Local::new(scope, value).is_true(),
            "{call} is missing or returned something"
        );
    }
}
