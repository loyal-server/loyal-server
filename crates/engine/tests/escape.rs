//! App code that tries to get out of its sandbox, or to get hold of ours.

mod common;

use common::{App, run};
use serde_json::json;

#[test]
fn text_cannot_become_code() {
    for body in [
        "return eval('1 + 1')",
        "return (0, eval)('1 + 1')",
        "return new Function('return 1')()",
        "return Function('return 1')()",
        "return log.constructor('return 1')()",
        "return await (async () => {}).constructor('return 1')()",
        "return (function* () {}).constructor('yield 1')().next()",
        "return await (async function* () {}).constructor('yield 1')().next()",
    ] {
        let result = run(body);
        assert!(result.starts_with("threw:"), "{body}\n  {result}");
    }
}

#[test]
fn nothing_can_be_imported() {
    for target in [
        "ext:core/mod.js",
        "ext:core/ops",
        "node:fs",
        "file:///etc/passwd",
        "./other.js",
        "data:text/javascript,export default 1",
        "https://example.com/x.js",
        "app:///server/app.js",
        "host:setup",
    ] {
        let result = run(&format!("return Object.keys(await import({target:?}))"));
        assert!(result.contains("is not allowed"), "{target}\n  {result}");
        let code = format!("import * as x from {target:?}; export default {{ endpoints: [] }};");
        assert!(App::load(&code).is_err(), "static import of {target}");
    }
}

#[test]
fn removed_globals_stay_removed() {
    for name in [
        "Deno",
        "__bootstrap",
        "__infra",
        "WebAssembly",
        "SharedArrayBuffer",
        "Atomics",
        "fetch",
        "process",
        "require",
    ] {
        assert_eq!(
            run(&format!("return typeof {name}")),
            "returned: \"undefined\"",
            "{name}"
        );
    }
}

#[test]
fn stack_traces_do_not_leak_host_functions() {
    let result = run(
        "let found = [];
         Error.prepareStackTrace = (_, sites) => sites;
         for (const site of new Error().stack) {
           for (const name of ['getThis', 'getFunction']) {
             try { const value = site[name]?.(); if (value) found.push(name + ':' + typeof value); } catch {}
           }
         }
         return found;",
    );
    assert_eq!(result, "returned: []");
}

/// Wraps every replaceable built-in method and puts setters under every name our
/// code might use. Notes any host function or value that comes by.
const TRAPS: &str = r#"
const { apply, ownKeys, getOwnPropertyDescriptor: describe, defineProperty } = Reflect;
const source = Function.prototype.toString, add = Array.prototype.push, test = RegExp.prototype.exec;
const seen = []; let wrapped = 0, busy = false, armed = false;
const note = (where, value) => {
  if (value === null || (typeof value !== "function" && typeof value !== "object")) return;
  if (typeof value === "object" && !value.core && !value.ops && !value.op_log) return;
  const text = typeof value === "function" ? apply(source, value, []) : "object with host functions";
  if (typeof value === "object" || apply(test, /\bop_|Deno|nextPromiseId|\.handler\(/, [text])) apply(add, seen, [where + ": " + text.slice(0, 60)]);
};
const traps = () => {
  for (const name of ["Deno", "core", "ops", "op_log", "op_sleep", "op_run_microtasks", "op_panic", "bootstrap",
    "__bootstrap", "primordials", "internals", "asyncStub", "held by the host", "WebAssembly", "SharedArrayBuffer",
    "eventLoopTick", "buildCustomError", "console", "0", "1", "2", "then"]) {
    defineProperty(Object.prototype, name, { configurable: true, get() { return undefined; },
      set(value) {
        const kind = armed ? typeof value : "ignored";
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
  seen.length = 0; armed = true;
};
const use = async ({ log, sleep }) => {
  log("x"); await sleep(0); await sleep(1);
  try { log(Symbol("s"), { a: 1 }); log({ toString: null, valueOf: null }); } catch {}
  return wrapped > 300 ? seen : ["too few wrapped"];
};
"#;

/// Laid while loading, so they are in place when V8 and `deno_core` start.
#[test]
fn traps_laid_by_top_level_code_catch_nothing() {
    let app = App::new(&format!("{TRAPS} traps();"), "[{ handler: use }]").unwrap();
    let result = app.call(0, json!(null));
    assert!(result.starts_with("returned: []\n"), "{result}");
}

#[test]
fn traps_laid_by_a_handler_catch_nothing() {
    let app = App::new(
        TRAPS,
        "[{ handler(context) { traps(); return use(context); } }]",
    )
    .unwrap();
    let result = app.call(0, json!(null));
    assert!(result.starts_with("returned: []\n"), "{result}");
}
