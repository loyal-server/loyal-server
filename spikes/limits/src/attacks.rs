//! Handler bodies that try to hang the server or use up its memory.

use crate::Failure;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Expect {
    Time,
    /// A normal JS error whose text contains this.
    Error(&'static str),
    /// Either limit. Which one trips first depends on how busy the machine is.
    Stopped,
    /// V8 does not notice the stop request in time, or ever. Only killing the
    /// process helps, so these are left out of the soak.
    KillOnly,
}

impl Expect {
    pub fn matches(self, failure: &Failure) -> bool {
        match (self, failure) {
            (Self::Stopped, _) => true,
            (Self::Time, Failure::Time) => true,
            (Self::Error(text), Failure::App(error)) => error.contains(text),
            _ => false,
        }
    }
}

use Expect::*;

pub const ATTACKS: &[(&str, Expect, &str)] = &[
    // Time
    ("loop", Time, "while (true) {}"),
    (
        "loop_uncatchable",
        Time,
        "while (true) { try { while (true) {} } catch {} finally { continue; } }",
    ),
    (
        "promise_chain",
        Time,
        "(function next() { Promise.resolve().then(next); })(); await new Promise(() => {});",
    ),
    ("await_forever", Time, "while (true) await null;"),
    ("timer_chain", Time, "while (true) await sleep(0);"),
    ("long_sleep", Time, "await sleep(1e9);"),
    ("regex", Time, "/^(a+)+$/.test('a'.repeat(50) + '!');"),
    (
        "sort",
        Time,
        "while (true) Array.from({ length: 1e5 }, Math.random).sort();",
    ),
    ("bigint", Stopped, "let n = 3n; while (true) n *= n;"),
    (
        "bigint_text",
        Stopped,
        "return String(7n ** 50000000n).length;",
    ),
    (
        "slow_getter",
        Time,
        "return { get x() { while (true) {} } };",
    ),
    (
        "slow_to_json",
        Time,
        "return { toJSON() { while (true) {} } };",
    ),
    (
        "stack_hook",
        Time,
        "Error.prepareStackTrace = () => { while (true) {} }; throw new Error('x');",
    ),
    // One built-in call that may never check for a stop request
    (
        "native_includes",
        KillOnly,
        "return Array.prototype.includes.call({ length: 2 ** 53 - 1 }, 1);",
    ),
    (
        "native_index_of",
        KillOnly,
        "return Array.prototype.indexOf.call({ length: 2 ** 53 - 1 }, 1);",
    ),
    (
        "native_last_index_of",
        KillOnly,
        "return Array.prototype.lastIndexOf.call({ length: 2 ** 53 - 1 }, 1);",
    ),
    (
        "native_reverse",
        KillOnly,
        "return Array.prototype.reverse.call({ length: 2 ** 53 - 1 });",
    ),
    (
        "native_copy_within",
        KillOnly,
        "return Array.prototype.copyWithin.call({ length: 2 ** 53 - 1 }, 0, 1);",
    ),
    (
        "native_fill",
        Stopped,
        "return Array.prototype.fill.call(new Proxy({ length: 2 ** 53 - 1 }, { set: () => true }), 1);",
    ),
    (
        "native_join",
        KillOnly,
        "return Array.prototype.join.call({ length: 2 ** 32 - 1 }, '');",
    ),
    (
        "native_typed_sort",
        Stopped,
        "const t = new Float64Array(8e6).map(Math.random); while (true) t.slice().sort();",
    ),
    (
        "native_string_search",
        Stopped,
        "return 'a'.repeat(2 ** 28).indexOf('a'.repeat(2 ** 20) + 'b');",
    ),
    // Heap
    (
        "objects",
        Stopped,
        "const a = []; while (true) a.push({ a });",
    ),
    (
        "strings",
        Stopped,
        "const a = []; let i = 0; while (true) a.push(String(i++).repeat(1000));",
    ),
    (
        "string_double",
        Stopped,
        "let s = 'x'; while (true) { s += s; s.charCodeAt(0); }",
    ),
    (
        "string_flat",
        Stopped,
        "const a = []; while (true) { const s = 'ab'.repeat(2 ** 27); /z/.test(s); a.push(s); }",
    ),
    (
        "array_fill",
        Stopped,
        "const a = []; while (true) a.push(new Array(1e7).fill(1.5));",
    ),
    (
        "array_huge",
        KillOnly,
        "return new Array(2 ** 27).fill({}).length;",
    ),
    (
        "array_from",
        KillOnly,
        "return Array.from({ length: 2 ** 28 }).length;",
    ),
    (
        "map",
        Stopped,
        "const m = new Map(); let i = 0; while (true) m.set(i++, i);",
    ),
    (
        "json_text",
        Stopped,
        "const a = new Array(1e6).fill('x'.repeat(1000)); while (true) JSON.stringify(a);",
    ),
    (
        "split",
        Stopped,
        "const s = 'a,'.repeat(5e7); const a = []; while (true) a.push(s.split(','));",
    ),
    (
        "closures",
        Stopped,
        "let f = null; while (true) { const g = f; f = () => g; }",
    ),
    (
        "heap_after_catch",
        Stopped,
        "const a = []; while (true) { try { while (true) a.push([a]); } catch {} }",
    ),
    ("big_result", Stopped, "return 'x'.repeat(2 ** 28);"),
    // Memory outside the heap
    (
        "buffer_one",
        Error("array buffer"),
        "return new ArrayBuffer(2 ** 32).byteLength;",
    ),
    (
        "buffer_many",
        Stopped,
        "const a = []; while (true) a.push(new Uint8Array(1e6).fill(1));",
    ),
    (
        "buffer_small",
        Stopped,
        "const a = []; while (true) a.push(new Uint8Array(100).buffer);",
    ),
    (
        "buffer_resizable",
        Error("resizable"),
        "const a = []; while (true) { const b = new ArrayBuffer(0, { maxByteLength: 6e7 }); b.resize(6e7); new Uint8Array(b).fill(1); a.push(b); }",
    ),
    (
        "buffer_reserve",
        Error("resizable"),
        "const a = []; while (true) a.push(new ArrayBuffer(0, { maxByteLength: 6e7 }));",
    ),
    (
        "intl",
        Stopped,
        "const a = []; while (true) a.push(new Intl.DateTimeFormat('en', { timeZone: 'UTC' }));",
    ),
    (
        "buffer_constructor",
        Error("resizable"),
        "const B = new Uint8Array(1).buffer.slice(0).constructor; class C extends B {} return Reflect.construct(B, [0, { maxByteLength: 1 }], C).resizable;",
    ),
    (
        "buffer_species",
        Error("resizable"),
        "const B = ArrayBuffer[Symbol.species]; return new B(0, { maxByteLength: 1 }).resizable;",
    ),
    // Our own host functions
    (
        "log_flood",
        Stopped,
        "const s = 'x'.repeat(1e6); while (true) log(s);",
    ),
    ("sleep_flood", Stopped, "while (true) sleep(1e6);"),
    // Stack
    (
        "recursion",
        Error("call stack"),
        "(function f() { f(); })();",
    ),
    (
        "deep_json_in",
        Stopped,
        "return JSON.parse('['.repeat(1e6) + ']'.repeat(1e6));",
    ),
    (
        "deep_json_out",
        Stopped,
        "let a = []; for (let i = 0; i < 5000; i++) a = [a]; return a;",
    ),
    (
        "deep_regex",
        Stopped,
        "return new RegExp('('.repeat(1e6) + ')'.repeat(1e6)).test('');",
    ),
    (
        "deep_concat",
        Stopped,
        "let s = ''; for (let i = 0; i < 1e6; i++) s = 'a' + s + 'b'; return s.indexOf('zz') + 'x'.repeat(-1);",
    ),
];

pub fn bundle(body: &str) -> String {
    format!("export default {{ async handler({{ log, sleep }}) {{ {body} }} }};")
}

/// One app holding every attack, next to the endpoint `good`.
pub fn saved_bundle(good: &str) -> String {
    let mut code = good.split("export {").next().unwrap().to_string();
    code += "const good = orders_create_default;\nconst attacks = {";
    for (name, _, body) in ATTACKS {
        code += &format!("{name:?}: async ({{ log, sleep }}) => {{ {body} }},\n");
    }
    code + "};\nexport default { handler: (context) =>
        context.input.attack ? attacks[context.input.attack](context) : good.handler(context) };"
}
