//! What apps can do, and what they are told when something is wrong.

mod common;

use common::{App, run};
use serde_json::json;

#[test]
fn endpoints_are_described_and_called() {
    let app = App::load(
        "export default { config: { name: 'shop' }, endpoints: [
           ['a.js', { name: 'a', method: 'GET', path: '/a', access: 'public', handler: () => 'A' }],
           ['b.js', { name: 'b', rateLimit: 5, handler: async ({ input }) => ({ twice: input.n * 2 }) }],
           ['c.js', 'text'],
         ] };",
    )
    .unwrap();
    assert_eq!(
        app.description,
        json!({ "config": { "name": "shop" }, "endpoints": [
            { "file": "a.js", "name": "a", "method": "GET", "path": "/a", "access": "public", "hasHandler": true, "mentionsFetch": false, "other": [] },
            { "file": "b.js", "name": "b", "hasHandler": true, "mentionsFetch": false, "other": ["rateLimit"] },
            { "file": "c.js" },
        ] })
    );
    let results = app.calls(&[(0, json!(null)), (1, json!({ "n": 21 })), (1, json!(null))]);
    assert_eq!(
        results[..2],
        [r#"returned: "A""#, r#"returned: {"twice":42}"#]
    );
    assert!(results[2].starts_with("threw: TypeError: Cannot read properties of null"));
    assert!(
        results[2].contains("app:///server/app.js:3:"),
        "{}",
        results[2]
    );
}

#[test]
fn errors_in_handlers_fail_only_the_call() {
    for (body, expected) in [
        ("throw new Error('sync')", "threw: Error: sync"),
        ("throw undefined", "threw: undefined"),
        ("return Promise.reject(7)", "threw: 7"),
        ("const a = {}; a.a = a; return a", "circular"),
        ("return 1n", "BigInt"),
        ("return () => {}", "did not return a JSON value"),
        ("(function f() { f() })()", "call stack"),
        (
            "queueMicrotask(() => { throw new Error('lost') }); await sleep(1); return 1",
            "lost",
        ),
        (
            "Promise.reject(new Error('lost')); await sleep(1); return 1",
            "lost",
        ),
        (
            "sleep(0).then(() => { throw new Error('lost') }); await sleep(5); return 1",
            "lost",
        ),
        ("await new Promise(() => {})", "threw: "),
    ] {
        let result = run(body);
        assert!(
            result.contains(expected) && result.starts_with("threw"),
            "{body}\n  {result}"
        );
    }
    assert_eq!(run(""), "returned: null");
}

#[test]
fn an_error_cannot_be_endless() {
    let result = run("throw new Error('x'.repeat(1e7))");
    assert!(result.starts_with("threw: Error: xxx") && result.len() < 20_000);
}

#[test]
fn logs_keep_their_order_and_have_a_limit() {
    let result = run("log('a', 1, { b: [2] }, null, undefined, Symbol('s')); console.error(new RangeError('bad'));
        console.debug('d'); console.warn('w'); console.info('i');
        const c = {}; c.c = c; log(c); return 1;");
    assert!(
        result.starts_with("returned: 1\nlog: a 1 {\"b\":[2]} null undefined Symbol(s)\nerror: RangeError: bad\n    at"),
        "{result}"
    );
    assert!(
        result.ends_with("\ndebug: d\nwarn: w\nlog: i\nlog: [object Object]"),
        "{result}"
    );
    let result = run("for (let i = 0; i < 1e5; i++) log('x'.repeat(100)); return 1;");
    assert!(result.contains("\nkept 1598, dropped 98402"), "{result}");
}

/// Each runtime starts from the same copy and changes only its own.
#[test]
fn calls_share_no_state() {
    let app = App::new(
        "let calls = 0; const list = []; const random = Math.random();",
        "[{ handler() { calls++; list.push(1); globalThis.mark = (globalThis.mark ?? 0) + 1;
           return { calls, length: list.length, mark, loaded: random, random: Math.random(), now: Date.now() }; } }]",
    )
    .unwrap();
    let results = app.calls(&[(0, json!(null)), (0, json!(null))]);
    let read = |text: &String| -> serde_json::Value {
        serde_json::from_str(text.strip_prefix("returned: ").unwrap()).unwrap()
    };
    let (first, second) = (read(&results[0]), read(&results[1]));
    for field in ["calls", "length", "mark"] {
        assert_eq!((&first[field], &second[field]), (&json!(1), &json!(1)));
    }
    assert_ne!(first["random"], second["random"]);
    let now = std::time::SystemTime::now();
    let now = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64;
    assert!((now - second["now"].as_f64().unwrap()).abs() < 5_000.0);
    // What top-level code computed is fixed when the app is loaded.
    assert_eq!(first["loaded"], second["loaded"]);
}

/// Top-level code sees other random values each time an app is loaded.
#[test]
fn random_values_differ_between_loads() {
    let load = || {
        let app = App::new("const r = Math.random();", "[{ handler: () => r }]").unwrap();
        app.call(0, json!(null))
    };
    assert_ne!(load(), load());
}

#[test]
fn apps_that_do_not_load_say_why() {
    for (code, reason) in [
        ("\nexport default {", "SyntaxError: Unexpected end of input"),
        (
            "throw new Error('top level')",
            "Error: top level\n    at app:///server/app.js:1:",
        ),
        ("await new Promise(() => {});", "never resolved"),
        ("import fs from 'node:fs';", "\"node:fs\" is not allowed"),
        ("export const x = 1;", "Cannot read properties of undefined"),
        (
            "Object.freeze(globalThis); export default { endpoints: [] };",
            "must not freeze globalThis",
        ),
        (
            "Object.preventExtensions(globalThis); export default { endpoints: [] };",
            "must not freeze globalThis",
        ),
        (
            "Object.freeze(Error); export default { endpoints: [] };",
            "must not freeze Error",
        ),
        (
            "Object.defineProperty(Iterator, 'concat', { value: 1 }); export default { endpoints: [] };",
            "must not lock Iterator.concat",
        ),
        (
            "Object.defineProperty(globalThis, 'SharedArrayBuffer', { set() {} }); export default { endpoints: [] };",
            "must not lock globalThis.SharedArrayBuffer",
        ),
        (
            "const c = {}; c.c = c; export default { config: c, endpoints: [] };",
            "circular",
        ),
    ] {
        let error = App::load(code).err().expect(code);
        assert!(
            error.contains(reason) && !error.contains("crashed"),
            "{code}\n  {error}"
        );
    }
}

/// App code may add globals of its own, as some packages do. They must not let
/// V8's versions back in.
#[test]
fn globals_added_by_the_app_are_kept() {
    let app = App::new(
        "globalThis.process = { env: {} };
         for (const name of ['WebAssembly', 'Deno', 'held by the host']) globalThis[name] = 'mine';
         const stolen = [];
         Object.defineProperty(globalThis, 'SharedArrayBuffer', { configurable: true, get: () => 'mine', set: (value) => stolen.push(typeof value) });",
        "[{ handler: () => [typeof process.env, WebAssembly, Deno, globalThis['held by the host'], SharedArrayBuffer, stolen] }]",
    )
    .unwrap();
    assert_eq!(
        app.call(0, json!(null)),
        r#"returned: ["object","mine","mine","mine","mine",[]]"#
    );
}

/// V8 adds a few features when it starts from a snapshot, so top-level code does
/// not see them, and an app's own versions must survive. If this list changes
/// with a V8 upgrade, change `setup.js` too: a missing name can crash V8.
#[test]
fn features_added_at_startup_do_not_clash_with_the_app() {
    let app = App::new(
        "const list = () => {
           const names = [];
           for (const name of Reflect.ownKeys(globalThis)) {
             const value = globalThis[name];
             if (value === globalThis || value === null || !/function|object/.test(typeof value)) continue;
             for (const key of Reflect.ownKeys(value)) names.push(`${String(name)}.${String(key)}`);
             for (const key of Reflect.ownKeys(value.prototype ?? {})) names.push(`${String(name)}.prototype.${String(key)}`);
           }
           return names;
         };
         const early = new Set(list());",
        "[{ handler: () => list().filter((name) => !early.has(name) && !name.startsWith('Temporal.')).sort().join(' ') }]",
    )
    .unwrap();
    assert_eq!(
        app.call(0, json!(null)),
        "returned: \"Date.prototype.toTemporalInstant Iterator.concat Iterator.prototype.includes Iterator.prototype.join Iterator.zip Iterator.zipKeyed\""
    );

    let app = App::new(
        "Error.stackTraceLimit = 50;
         Iterator.concat = () => 'mine';
         Iterator.prototype.join = () => 'mine';
         Date.prototype.toTemporalInstant = () => 'mine';
         for (const name of ['get', 'set', 'value']) Object.defineProperty(Object.prototype, name, { __proto__: null, value: 1, configurable: true });
         Reflect.defineProperty = Reflect.deleteProperty = () => { throw new Error('replaced'); };
         globalThis.Temporal = 'mine';",
        "[{ handler: () => [Error.stackTraceLimit, Iterator.concat(), [].values().join(), new Date().toTemporalInstant(), Temporal] }]",
    )
    .unwrap();
    for result in app.calls(&[(0, json!(null)), (0, json!(null))]) {
        assert_eq!(result, r#"returned: [50,"mine","mine","mine","mine"]"#);
    }
}

/// We replace the `ArrayBuffer` constructor to refuse resizable buffers.
#[test]
fn ordinary_buffers_still_work() {
    let result = run(
        "const b = new ArrayBuffer(8); class Sub extends ArrayBuffer {}
         let refused = false;
         try { new b.constructor(0, { maxByteLength: 8 }); } catch { refused = true; }
         return [b instanceof ArrayBuffer, b.byteLength, b.slice(2).byteLength, b.resizable, refused,
           new Uint8Array(b).buffer === b, new Sub(4) instanceof Sub, ArrayBuffer.isView(new DataView(b)),
           Object.prototype.toString.call(b), ArrayBuffer.name];",
    );
    assert_eq!(
        result,
        "returned: [true,8,6,false,true,true,true,true,\"[object ArrayBuffer]\",\"ArrayBuffer\"]"
    );
}

#[test]
fn declared_errors_are_told_apart_from_others() {
    let handler = |body: &str| {
        let app = format!(
            "export default {{ config: {{}}, endpoints: [['a.js', {{
               errors: {{ gone: {{}} }}, async handler({{ error }}) {{ {body} }} }}]] }};"
        );
        App::load(&app)
            .unwrap()
            .calls(&[(0, json!(null))])
            .remove(0)
    };
    for (body, expected) in [
        ("throw error('gone')", "declared: gone"),
        ("await null; throw error('gone')", "declared: gone"),
        (
            "try { throw error('gone') } catch { return 1 }",
            "returned: 1",
        ),
        (
            "const e = error('gone'); e.message = 'x'; throw e",
            "declared: gone",
        ),
        (
            "error('other')",
            "threw: TypeError: \"errors\" does not declare other",
        ),
        ("error('toString')", "does not declare toString"),
        ("throw { ...error('gone') }", "threw: "),
        ("throw Object.create(error('gone'))", "threw: "),
        ("return ['gone']", r#"returned: ["gone"]"#),
    ] {
        let result = handler(body);
        assert!(result.contains(expected), "{body}: {result}");
    }
}

#[test]
fn a_runtime_is_kept_only_if_nothing_is_left_running() {
    let app = App::load(
        "let count = 0; const held = [];
         const handlers = {
           count: () => ++count,
           declared: ({ error }) => { throw error('gone'); },
           throws: () => { throw new Error('x'); },
           sleeps: ({ sleep, log }) => { sleep(50).then(() => log('late')); return 1; },
           rejects: () => { Promise.reject(new Error('late')); return 1; },
           ticks: () => { let p = Promise.resolve(); for (let i = 0; i < 5; i++) p = p.then(() => ++count); return 1; },
           spins: () => { queueMicrotask(function again() { queueMicrotask(again); }); return 1; },
           hoards: () => { for (let i = 0; i < 45; i++) held.push(new Array(131072).fill(i)); return 1; },
         };
         export default { config: {}, endpoints: [['a.js', {
           errors: { gone: {} }, handler: (context) => handlers[context.input](context) }]] };",
    )
    .unwrap();
    let call = |name: &str| (0, json!(name));
    for (between, expected, next) in [
        ("count", "returned: 2 (kept)", "returned: 3 (kept)"),
        ("declared", "declared: gone (kept)", "returned: 2 (kept)"),
        ("ticks", "returned: 1 (kept)", "returned: 7 (kept)"),
        ("throws", "threw: Error: x", "returned: 1 (kept)"),
        ("sleeps", "returned: 1 (not kept)", "returned: 1 (kept)"),
        ("rejects", "(not kept)", "returned: 1 (kept)"),
        ("spins", "stopped: Time (not kept)", "returned: 1 (kept)"),
        ("hoards", "returned: 1 (not kept)", "returned: 1 (kept)"),
    ] {
        let results = app.calls_in_one(&[call("count"), call(between), call("count")]);
        assert_eq!(results[0], "returned: 1 (kept)");
        assert!(results[1].contains(expected), "{between}: {results:?}");
        assert_eq!(results[2], next, "{between}");
    }
}
