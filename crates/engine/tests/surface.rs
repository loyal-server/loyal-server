//! Permanent check: what can app code reach?

mod common;

use std::collections::BTreeSet;

use common::App;
use serde_json::{Value, json};

/// The functions written in JS, not built into V8, that app code may hold.
const HOST_FUNCTIONS: &[&str] = &[
    "context.crypto.hmacSha256",
    "context.crypto.hmacSha512",
    "context.crypto.randomBytes",
    "context.crypto.randomUUID",
    "context.crypto.sha256",
    "context.crypto.sha512",
    "context.crypto.timingSafeEqual",
    "context.db.all",
    "context.db.batch",
    "context.db.first",
    "context.db.run",
    "context.db.transaction",
    "context.error",
    "context.fetch",
    "context.log",
    "globalThis.queueMicrotask",
    "context.sleep",
    "context.track",
    "globalThis.console.debug",
    "globalThis.console.error",
    "globalThis.console.warn",
];

/// Any change to surface.txt is a change to what app code can reach, for example
/// after a V8 upgrade. Review the diff, then run with UPDATE_SURFACE=1.
#[test]
fn only_reviewed_names_are_reachable() {
    let app = App::load(include_str!("common/walk.js")).unwrap();
    let found = app.call(0, json!(null));
    let found: Value = serde_json::from_str(
        found
            .lines()
            .next()
            .unwrap()
            .strip_prefix("returned: ")
            .unwrap(),
    )
    .unwrap();
    let allowed: BTreeSet<String> =
        serde_json::from_str(include_str!("../src/js/allowed_globals.json")).unwrap();
    let mut current = BTreeSet::new();
    for entry in found.as_array().unwrap() {
        let path = entry["path"].as_str().unwrap();
        if let Some(rest) = path.strip_prefix("globalThis.") {
            let name = rest.split(['.', '[', '<']).next().unwrap();
            assert!(
                allowed.contains(name) || name == "__proto__",
                "new global: {path}"
            );
        }
        if entry["native"] == false {
            assert!(
                HOST_FUNCTIONS.contains(&path),
                "unexpected JS function: {path}"
            );
        }
        for word in ["op_", "Deno", "__bootstrap", "primordials", "__infra"] {
            assert!(!path.contains(word), "host internals reachable: {path}");
        }
        current.insert(path);
    }
    assert!(current.len() > 500, "the walker found too little");

    let record = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/surface.txt");
    if std::env::var_os("UPDATE_SURFACE").is_some() {
        let lines: Vec<_> = current.iter().copied().collect();
        std::fs::write(record, lines.join("\n") + "\n").unwrap();
    }
    let recorded = std::fs::read_to_string(record).unwrap_or_default();
    let recorded: BTreeSet<_> = recorded.lines().collect();
    assert!(
        recorded == current,
        "the surface changed\nadded: {:#?}\nremoved: {:#?}",
        current.difference(&recorded).collect::<Vec<_>>(),
        recorded.difference(&current).collect::<Vec<_>>()
    );
}
