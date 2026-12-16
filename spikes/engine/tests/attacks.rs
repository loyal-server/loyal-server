//! Each attack is an app bundle. It must fail on its own and leave the process
//! and the runtime usable.

mod common;

use serde_json::json;
use spike_engine::Engine;

/// Runs `body` inside a handler and returns its result or error as text.
async fn attack(body: &str) -> String {
    let bundle =
        format!("export default {{ async handler({{ input, log, sleep }}) {{ {body} }} }};");
    let mut engine = match Engine::load(&bundle, None).await {
        Ok(engine) => engine,
        Err(error) => return format!("load failed: {error}"),
    };
    match engine.call(&json!({})).await {
        Ok(value) => format!("returned: {value}"),
        Err(error) => format!("threw: {error}"),
    }
}

#[tokio::test]
async fn text_cannot_become_code() {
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
        let result = attack(body).await;
        assert!(result.starts_with("threw:"), "{body}\n  {result}");
    }
}

#[tokio::test]
async fn nothing_can_be_imported() {
    for target in [
        "ext:core/mod.js",
        "ext:core/ops",
        "node:fs",
        "file:///etc/passwd",
        "./other.js",
        "data:text/javascript,export default 1",
        "https://example.com/x.js",
        "app:///endpoint.js",
        "host:harden",
    ] {
        let result = attack(&format!("return Object.keys(await import({target:?}))")).await;
        assert!(result.contains("is not allowed"), "{target}\n  {result}");
        let bundle =
            format!("import * as x from {target:?}; export default {{ handler: () => 1 }};");
        assert!(
            Engine::load(&bundle, None).await.is_err(),
            "static import of {target}"
        );
    }
}

#[tokio::test]
async fn removed_globals_stay_removed() {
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
        "ShadowRealm",
    ] {
        let result = attack(&format!("return typeof {name}")).await;
        assert_eq!(result, "returned: \"undefined\"", "{name}");
    }
}

#[tokio::test]
async fn stack_traces_do_not_leak_host_functions() {
    let result = attack(
    "let found = [];
     Error.prepareStackTrace = (_, sites) => sites;
     for (const site of new Error().stack) {
       for (const name of ['getThis', 'getFunction']) {
         try { const value = site[name]?.(); if (value) found.push(name + ':' + typeof value); } catch {}
       }
     }
     return found;",
  )
  .await;
    assert_eq!(result, "returned: []");
}

/// Wraps every replaceable built-in method, then uses the host functions. None
/// of the wrappers may be handed a host function that app code cannot name.
#[tokio::test]
async fn replaced_builtins_do_not_receive_host_functions() {
    let bundle = r#"
    const { apply, ownKeys, getOwnPropertyDescriptor: describe, defineProperty } = Reflect;
    const source = Function.prototype.toString, test = RegExp.prototype.exec, add = Array.prototype.push;
    const seen = []; let wrapped = 0, busy = false;
    const note = (value) => {
      if (typeof value !== "function") return;
      const text = apply(source, value, []);
      if (apply(test, /\bop_|Deno|endpoint\.handler|nextPromiseId/, [text])) apply(add, seen, [text.slice(0, 60)]);
    };
    const wrap = (owner) => {
      for (const key of ownKeys(owner)) {
        const { value, writable, configurable } = describe(owner, key);
        if (typeof value !== "function" || key === "constructor" || !(writable || configurable)) continue;
        const replacement = function (...args) {
          if (!busy) {
            busy = true;
            try { note(this); for (let i = 0; i < args.length; i++) note(args[i]); } finally { busy = false; }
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
        owners[owners.length] = value;
        if (value.prototype) owners[owners.length] = value.prototype;
      }
    }
    export default {
      async handler({ log, sleep }) {
        for (let i = 0; i < owners.length; i++) wrap(owners[i]);
        log("x");
        await sleep(0); await sleep(1);
        try { log(Symbol("s")); log({ toString: null, valueOf: null }); } catch {}
        return { wrapped, seen };
      },
    };"#;
    let mut engine = Engine::load(bundle, None).await.unwrap();
    let result = engine.call(&json!({})).await.unwrap();
    assert!(result["wrapped"].as_u64().unwrap() > 300, "{result}");
    assert_eq!(result["seen"], json!([]));
}

#[tokio::test]
async fn bad_handlers_give_errors_not_crashes() {
    for (bundle, expected) in [
        (
            "export default { handler() { throw new Error('sync') } }",
            "sync",
        ),
        (
            "export default { async handler() { throw new Error('rejected') } }",
            "rejected",
        ),
        (
            "export default { handler() { throw undefined } }",
            "undefined",
        ),
        (
            "export default { handler() { return Promise.reject() } }",
            "undefined",
        ),
        (
            "export default { handler() {} }",
            "did not return a JSON value",
        ),
        (
            "export default { handler() { const a = {}; a.a = a; return a } }",
            "circular",
        ),
        ("export default { handler() { return 1n } }", "BigInt"),
        (
            "export default { handler: () => new Promise(() => {}) }",
            "pending",
        ),
        ("export default {}", "not a function"),
        (
            "export default { handler() { (function f() { f() })() } }",
            "call stack",
        ),
    ] {
        let mut engine = Engine::load(bundle, None).await.unwrap();
        let error = engine.call(&json!({})).await.unwrap_err().to_string();
        assert!(error.contains(expected), "{bundle}\n  {error}");
    }
    for bundle in [
        "export default {",
        "throw new Error('top level')",
        "export const x = 1",
    ] {
        let loaded = Engine::load(bundle, None).await;
        let failed = match loaded {
            Ok(mut engine) => engine.call(&json!({})).await.is_err(),
            Err(_) => true,
        };
        assert!(failed, "{bundle}");
    }
}

#[tokio::test]
async fn a_runtime_survives_errors() {
    let bundle = "export default { handler({ input }) { if (input.fail) throw new Error('no'); return 'ok' } }";
    let mut engine = Engine::load(bundle, None).await.unwrap();
    for _ in 0..1000 {
        assert!(engine.call(&json!({ "fail": true })).await.is_err());
        assert_eq!(engine.call(&json!({})).await.unwrap(), json!("ok"));
    }
}

/// Second line of defense: even with `Deno.core.ops` in hand, the dangerous
/// operations do nothing. Skips hardening on purpose.
#[tokio::test]
async fn operations_are_disabled_even_if_reached() {
    common::assert_operations_disabled(None);
}

#[tokio::test]
async fn errors_in_background_work_fail_the_call() {
    for body in [
        "queueMicrotask(() => { throw new Error('lost') }); await sleep(1); return 1",
        "Promise.reject(new Error('lost')); await sleep(1); return 1",
        "sleep(0).then(() => { throw new Error('lost') }); await sleep(5); return 1",
    ] {
        let result = attack(body).await;
        assert!(result.contains("lost"), "{body}\n  {result}");
    }
}

/// We replace the `ArrayBuffer` constructor to refuse resizable buffers.
#[tokio::test]
async fn ordinary_buffers_still_work() {
    let result = attack(
        "const b = new ArrayBuffer(8); class Sub extends ArrayBuffer {}
         let refused = false;
         try { new b.constructor(0, { maxByteLength: 8 }); } catch { refused = true; }
         return [b instanceof ArrayBuffer, b.byteLength, b.slice(2).byteLength, b.resizable, refused,
           new Uint8Array(b).buffer === b, new Sub(4) instanceof Sub, ArrayBuffer.isView(new DataView(b)),
           Object.prototype.toString.call(b), ArrayBuffer.name];",
    )
    .await;
    assert_eq!(
        result,
        "returned: [true,8,6,false,true,true,true,true,\"[object ArrayBuffer]\",\"ArrayBuffer\"]"
    );
}

#[tokio::test]
async fn a_log_flood_is_dropped_and_counted() {
    let bundle = "export default { handler({ log }) { for (let i = 0; i < 1e5; i++) log('x'.repeat(100)); return 1; } }";
    let mut engine = Engine::load(bundle, None).await.unwrap();
    engine.call(&json!({})).await.unwrap();
    let logs = engine.logs.borrow();
    assert!(logs.lines.len() > 1000 && logs.dropped > 1000);
    assert_eq!(logs.lines.len() as u64 + logs.dropped, 100_000);
}
