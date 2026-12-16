// Runs once per runtime, before any app code. Takes the host functions it needs,
// deletes every global that is not on the allowlist, and returns the only
// function Rust uses to call an endpoint. Deleting by allowlist means a global
// added by a future V8 upgrade is off until someone reviews it.
((allowedGlobals) => {
  "use strict";
  const { op_db, op_log, op_sleep } = Deno.core.ops;
  const { parse, stringify } = JSON;
  const { freeze, getOwnPropertyDescriptor, defineProperty } = Object;
  const { ownKeys, deleteProperty } = Reflect;
  const toText = String;

  const log = freeze((message) => op_log(toText(message)));
  const sleep = freeze(async (ms) => {
    await op_sleep(ms >>> 0);
  });

  const db = freeze({
    all: freeze(async (sql, ...params) => parse(await op_db(stringify({ sql: toText(sql), params })))),
  });

  const allowed = new Set(allowedGlobals);
  for (const key of ownKeys(globalThis)) {
    if (allowed.has(key)) continue;
    if (!deleteProperty(globalThis, key)) {
      throw new Error(`cannot remove global ${toText(key)}`);
    }
  }

  // V8's own console talks to the inspector. Replace it with ours.
  defineProperty(globalThis, "console", {
    value: freeze({ log, info: log, warn: log, error: log, debug: log }),
    writable: true,
    enumerable: false,
    configurable: true,
  });

  // `deno_core`'s version reports errors through an operation we disable. Here a
  // throwing callback becomes an unhandled rejection, which fails the call.
  const queueMicrotask = freeze((callback) => {
    if (typeof callback !== "function") throw new TypeError("callback must be a function");
    void (async () => {
      await null;
      callback();
    })();
  });
  defineProperty(globalThis, "queueMicrotask", {
    value: queueMicrotask,
    writable: true,
    enumerable: true,
    configurable: true,
  });

  // Resizable buffers reserve memory directly from the system, past the
  // allocator that enforces our budget. Refuse them, and make sure the original
  // constructor cannot be reached through `buffer.constructor`.
  const { construct } = Reflect;
  const FixedArrayBuffer = new Proxy(ArrayBuffer, {
    construct(target, args, newTarget) {
      const options = args[1];
      if (typeof options === "object" && options !== null && options.maxByteLength !== undefined) {
        throw new TypeError("resizable ArrayBuffers are not supported");
      }
      return construct(target, [args[0]], newTarget);
    },
  });
  defineProperty(ArrayBuffer.prototype, "constructor", { value: FixedArrayBuffer });
  defineProperty(globalThis, "ArrayBuffer", { value: FixedArrayBuffer });

  // `deno_core` runs async operations through `operation.call(...)`. If app code
  // could replace `call`, it would be handed the raw operation.
  defineProperty(Function.prototype, "call", { writable: false, configurable: false });

  return async (endpoint, inputJson) => {
    const output = await endpoint.handler({ input: parse(inputJson), db, log, sleep });
    const text = stringify(output);
    if (text === undefined) throw new TypeError("handler did not return a JSON value");
    return text;
  };
})
