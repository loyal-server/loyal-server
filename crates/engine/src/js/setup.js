// Runs once, before any app code, while the app's snapshot is made. Takes what
// it needs from the built-ins, because app code may replace any of them later.
//
// Deletes every global that is not on the allowlist, so that one added by a
// future V8 upgrade is off until someone reviews it.
//
// Returns the functions that Rust uses. App code must never get hold of them.
((allowedGlobals) => {
  "use strict";
  const { op_log, op_request, op_sleep } = Deno.core.ops;
  const { parse, stringify } = JSON;
  const { freeze, hasOwn, keys } = Object;
  const { construct, defineProperty, deleteProperty, getOwnPropertyDescriptor, isExtensible, ownKeys, setPrototypeOf } =
    Reflect;
  const toText = String;

  const format = (value) => {
    if (typeof value === "object" && value !== null) {
      try {
        // Errors have no properties that JSON would show.
        const text = value instanceof Error ? value.stack : stringify(value);
        if (typeof text === "string") return text;
      } catch {
        // Circular, for example. The plain text has to do.
      }
    }
    return toText(value);
  };
  const log = freeze((...values) => {
    let line = "";
    for (let i = 0; i < values.length; i++) line += (i === 0 ? "" : " ") + format(values[i]);
    op_log(line);
  });
  const sleep = freeze(async (ms) => {
    await op_sleep(ms >>> 0);
  });
  // Asks the server for something. Only for calls that the server allows it for.
  const request = freeze(async (value) => {
    const text = stringify(value);
    if (typeof text !== "string") throw new TypeError("the request is not a JSON value");
    return parse(await op_request(text));
  });

  // Tells a handler's declared errors from all others. App code can make one with
  // any code, through `constructor`, so Rust checks what the endpoint declares.
  let codeOf;
  class DeclaredError extends Error {
    #code;
    constructor(code) {
      super(code);
      this.#code = code;
    }
    static {
      codeOf = (value) => (typeof value === "object" && value !== null && #code in value ? value.#code : undefined);
    }
  }

  const allowed = { __proto__: null };
  for (const name of allowedGlobals) allowed[name] = true;
  for (const key of ownKeys(globalThis)) {
    if (typeof key === "string" && allowed[key]) continue;
    if (!deleteProperty(globalThis, key)) throw new Error(`cannot remove global ${toText(key)}`);
  }

  // V8 adds this only when a runtime starts from a snapshot. Without it, errors
  // in top-level code would not say where they happened.
  Error.stackTraceLimit = 10;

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
  const FixedArrayBuffer = new Proxy(ArrayBuffer, {
    __proto__: null,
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

  // V8 adds some globals and features when a runtime starts from a snapshot,
  // after app code has run. It replaces a global of the same name, and crashes
  // if the app already has a property there or has frozen the object. So the
  // app's own versions are set aside before the snapshot is made. At startup,
  // Rust deletes every global that is not on the allowlist, and then they are
  // put back. A test keeps the names listed here complete.
  const features = [
    [globalThis, "globalThis", ["Temporal"]],
    [Error, "Error", ["stackTraceLimit"]],
    [Iterator, "Iterator", ["concat", "zip", "zipKeyed"]],
    [Iterator.prototype, "Iterator.prototype", ["join", "includes"]],
    [Date.prototype, "Date.prototype", ["toTemporalInstant"]],
  ];
  // A linked list, since app code can watch what is added to an array.
  let last = null;

  // Returns what is wrong, or an empty string.
  const move = (owner, ownerName, name) => {
    const own = getOwnPropertyDescriptor(owner, name);
    if (own === undefined) return "";
    if (!deleteProperty(owner, name)) return `app code must not lock ${ownerName}.${name}`;
    setPrototypeOf(own, null);
    last = { __proto__: null, owner, name, own, previous: last };
    return "";
  };
  const setAside = () => {
    for (let i = 0; i < features.length; i++) {
      const owner = features[i][0], ownerName = features[i][1], names = features[i][2];
      if (!isExtensible(owner)) return `app code must not freeze ${ownerName}`;
      for (let j = 0; j < names.length; j++) {
        const problem = move(owner, ownerName, names[j]);
        if (problem !== "") return problem;
      }
    }
    const names = ownKeys(globalThis);
    for (let i = 0; i < names.length; i++) {
      if (typeof names[i] !== "string" || allowed[names[i]]) continue;
      const problem = move(globalThis, "globalThis", names[i]);
      if (problem !== "") return problem;
    }
    return "";
  };
  const putBack = () => {
    for (; last !== null; last = last.previous) defineProperty(last.owner, last.name, last.own);
    return "";
  };

  // What the app declares, for Rust to check. `other` names the fields we do not
  // know, since ignoring one could mean ignoring a rule the developer relies on.
  const checkedFields = ["input", "output", "errors", "mcp", "limits", "reuse"];
  const describe = (app) => {
    // JSON leaves out functions, which would look as if nothing was declared.
    const declared = (value) => (typeof value === "function" || typeof value === "symbol" ? false : value);
    const endpoints = [];
    for (let i = 0; i < app.endpoints.length; i++) {
      const file = app.endpoints[i][0], endpoint = app.endpoints[i][1];
      let value = { file };
      if (typeof endpoint === "object" && endpoint !== null) {
        const { name, description, method, path, access, handler, ...other } = endpoint;
        const checked = { __proto__: null };
        for (let j = 0; j < checkedFields.length; j++) {
          const field = checkedFields[j];
          checked[field] = declared(other[field]);
          delete other[field];
        }
        const hasHandler = typeof handler === "function";
        value = { file, name, description, method, path, access, ...checked, hasHandler, other: keys(other) };
      }
      // A plain assignment would call setters that app code put on prototypes.
      defineProperty(endpoints, i, { __proto__: null, value, enumerable: true });
    }
    return stringify({ config: app.config, endpoints });
  };

  const invoke = async (app, index, inputJson, mayRequest) => {
    const endpoint = app.endpoints[index][1];
    const error = freeze((code) => {
      const { errors } = endpoint;
      if (typeof code !== "string" || typeof errors !== "object" || errors === null || !hasOwn(errors, code)) {
        throw new TypeError(`"errors" does not declare ${format(code)}`);
      }
      return new DeclaredError(code);
    });
    const context = { input: parse(inputJson), error, log, sleep };
    if (mayRequest) defineProperty(context, "request", { __proto__: null, value: request, enumerable: true });
    let output;
    try {
      output = await endpoint.handler(context);
    } catch (thrown) {
      const code = codeOf(thrown);
      if (code === undefined) throw thrown;
      // The only result that is not text.
      return [code];
    }
    const text = stringify(output === undefined ? null : output);
    if (text === undefined) throw new TypeError("the handler did not return a JSON value");
    return text;
  };

  return [describe, setAside, putBack, invoke];
})
