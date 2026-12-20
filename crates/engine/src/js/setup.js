// Runs once, before any app code, while the app's snapshot is made. Takes what
// it needs from the built-ins, because app code may replace any of them later.
//
// Deletes every global that is not on the allowlist, so that one added by a
// future V8 upgrade is off until someone reviews it.
//
// Returns the functions that Rust uses. App code must never get hold of them.
((allowedGlobals) => {
  "use strict";
  const { op_equal, op_hash, op_hmac, op_log, op_random, op_request, op_sleep, op_track } = Deno.core.ops;
  const { parse, stringify } = JSON;
  const { freeze, hasOwn, keys } = Object;
  const { apply, construct, defineProperty, deleteProperty, getOwnPropertyDescriptor, getPrototypeOf, isExtensible, ownKeys, setPrototypeOf } =
    Reflect;
  const toText = String;
  const { isView } = ArrayBuffer;
  const { fromBase64 } = Uint8Array;
  const { toBase64, toHex } = Uint8Array.prototype;
  const { indexOf, slice, toWellFormed } = String.prototype;
  const { isSafeInteger } = Number;
  const toSource = Function.prototype.toString;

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
  const logAt = (level) => freeze((...values) => {
    let line = "";
    for (let i = 0; i < values.length; i++) line += (i === 0 ? "" : " ") + format(values[i]);
    op_log(level, line);
  });
  const track = freeze((name, value = 1, labels) => {
    if (typeof name !== "string") throw new TypeError("use track(name), track(name, value) or track(name, value, labels)");
    if (!isSafeInteger(value)) throw new TypeError("the value of track() must be a whole number, such as cents");
    op_track(stringify([name, value, labels ?? null]));
  });
  const debug = logAt(0);
  const log = logAt(1);
  const warn = logAt(2);
  const logError = logAt(3);
  // The token of the open transaction. All other writes wait for it, so it must
  // not wait for anything else.
  let open = null;
  const checkNotOpen = (name) => {
    if (open !== null) throw new Error(`${name} cannot be used during a transaction. Use only what its function gets, and await the transaction before anything else`);
  };
  const sleep = freeze(async (ms) => {
    checkNotOpen("sleep");
    await op_sleep(ms >>> 0);
  });
  // Asks the server for something. Only for calls that the server allows it for.
  const request = freeze(async (value) => {
    const text = stringify(value);
    if (typeof text !== "string") throw new TypeError("the request is not a JSON value");
    return parse(await op_request(text));
  });

  // A problem with a stack that starts at `from`, where the developer's code called
  // us. Otherwise it would be lost if the handler returns our promise.
  const { captureStackTrace } = Error;
  class DatabaseError extends Error {
    constructor({ code, message }, at) {
      super(message);
      defineProperty(this, "code", { __proto__: null, value: code, enumerable: true });
      const { stack } = at;
      if (typeof stack === "string") this.stack = `DatabaseError: ${message}${apply(slice, stack, [apply(indexOf, stack, ["\n"])])}`;
    }
    static {
      defineProperty(this.prototype, "name", { __proto__: null, value: "DatabaseError" });
    }
  }

  // The server sends text as it is, and all other content as base64. App code can
  // confuse the next two by replacing built-ins, but only for itself.
  const toBytes = (given) => {
    // Half a pair would have no bytes of its own.
    const text = apply(toWellFormed, given, []);
    let length = 0;
    for (let i = 0; i < text.length; i++) {
      const code = text.charCodeAt(i);
      // Each half of a pair counts for two of its four bytes.
      length += code < 0x80 ? 1 : code < 0x800 || (code >= 0xd800 && code < 0xe000) ? 2 : 3;
    }
    const bytes = new Uint8Array(length);
    for (let i = 0, at = 0; i < text.length; i++) {
      const code = text.codePointAt(i);
      if (code < 0x80) {
        bytes[at++] = code;
        continue;
      }
      if (code < 0x800) {
        bytes[at++] = 0xc0 | (code >> 6);
      } else {
        if (code < 0x10000) {
          bytes[at++] = 0xe0 | (code >> 12);
        } else {
          bytes[at++] = 0xf0 | (code >> 18);
          bytes[at++] = 0x80 | ((code >> 12) & 0x3f);
          i++;
        }
        bytes[at++] = 0x80 | ((code >> 6) & 0x3f);
      }
      bytes[at++] = 0x80 | (code & 0x3f);
    }
    return bytes;
  };
  const toView = (value, problem) => {
    if (isView(value)) return new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    if (value instanceof ArrayBuffer) return new Uint8Array(value);
    throw new TypeError(problem);
  };
  const toContent = (body) => {
    if (body === undefined || body === null) return "";
    if (typeof body === "string") return body;
    const bytes = toView(body, "the body must be text or bytes. Use JSON.stringify for JSON");
    return { base64: apply(toBase64, bytes, []) };
  };

  const toData = (value) => (typeof value === "string" ? toBytes(value) : toView(value, "use text or bytes"));
  const hash = (is512) =>
    freeze((data) => {
      const result = new Uint8Array(is512 ? 64 : 32);
      op_hash(is512, toData(data), result);
      return result;
    });
  const hmac = (is512) =>
    freeze((key, data) => {
      const bytes = toData(key);
      // Most likely a value that is not there, and then anyone could sign.
      if (bytes.length === 0) throw new TypeError("the key is empty");
      const result = new Uint8Array(is512 ? 64 : 32);
      op_hmac(is512, bytes, toData(data), result);
      return result;
    });
  const randomBytes = freeze((length) => {
    if (!(length >= 0 && length <= 65536 && length % 1 === 0)) {
      throw new RangeError("the length must be a whole number from 0 to 65536");
    }
    const bytes = new Uint8Array(length);
    op_random(bytes);
    return bytes;
  });
  const randomUUID = freeze(() => {
    const bytes = randomBytes(16);
    // Says that this is version 4, the random one.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    const hex = apply(toHex, bytes, []);
    const part = (from, to) => hex.slice(from, to);
    return `${part(0, 8)}-${part(8, 12)}-${part(12, 16)}-${part(16, 20)}-${part(20, 32)}`;
  });
  const crypto = freeze({
    randomBytes,
    randomUUID,
    sha256: hash(false),
    sha512: hash(true),
    hmacSha256: hmac(false),
    hmacSha512: hmac(true),
    timingSafeEqual: freeze((a, b) => op_equal(toData(a), toData(b))),
  });

  const answered = ({ status, headers, body }) => {
    // Otherwise a missing header called "constructor" would be found.
    setPrototypeOf(headers, null);
    const text = () => {
      if (typeof body !== "string") throw new TypeError("the answer is not UTF-8 text. Use bytes()");
      return body[0] === "\ufeff" ? body.slice(1) : body;
    };
    return freeze({
      status,
      ok: status >= 200 && status < 300,
      headers: freeze(headers),
      text: async () => text(),
      json: async () => parse(text()),
      bytes: async () => (typeof body === "string" ? toBytes(body) : apply(fromBase64, Uint8Array, [body.base64])),
    });
  };
  const fetchWith = (isAllowed) =>
    freeze(async (url, options) => {
      if (!isAllowed) throw new Error('fetch can reach nothing: app.config.ts has no hosts in "fetch.allow"');
      checkNotOpen("fetch");
      const { method = "GET", headers = {}, body, ...other } = options ?? {};
      // Ignoring `redirect` or `signal`, for example, would be a surprise.
      const unknown = keys(other);
      if (unknown.length > 0) throw new TypeError(`fetch does not support "${unknown[0]}"`);
      const kind = typeof headers === "object" && headers !== null && getPrototypeOf(headers);
      if (kind !== null && kind !== Object.prototype) throw new TypeError("the headers must be a plain object");
      const names = keys(headers);
      const texts = { __proto__: null };
      for (let i = 0; i < names.length; i++) texts[names[i]] = toText(headers[names[i]]);
      const question = { url: toText(url), method: toText(method), headers: texts, body: toContent(body) };
      const answer = await request({ fetch: question });
      if (answer.error !== undefined) throw new Error(`fetch failed: ${answer.error}`);
      return answered(answer);
    });
  const noFetch = fetchWith(false), fetch = fetchWith(true);

  // What `sql` makes has this. Data from outside cannot, so it is never a query.
  const sqlParts = Symbol.for("loyal-server.sql");
  const toValue = (value) => {
    switch (typeof value) {
      case "string":
        return value;
      case "boolean":
        return value ? 1 : 0;
      case "number":
        // JSON would turn these into null.
        if (value - value !== 0) throw new TypeError(`a query cannot contain ${value}`);
        return value;
      case "undefined":
        throw new TypeError("a value in the query is undefined. Use null for no value");
      case "object": {
        if (value === null) return null;
        if (value instanceof Date) throw new TypeError("a query cannot contain a Date. Use toISOString() or getTime()");
        const hint = "a query can contain text, numbers, true, false, null and bytes. For lists and objects, use JSON.stringify, and json_each in the query";
        return { base64: apply(toBase64, toView(value, hint), []) };
      }
      default:
        throw new TypeError(`a query cannot contain a ${typeof value}`);
    }
  };
  const toQuery = (query, want) => {
    const parts = typeof query === "object" && query !== null ? query[sqlParts] : undefined;
    if (parts === undefined) throw new TypeError("queries must be made with sql`...`, which keeps values apart from the query");
    const values = [];
    for (let i = 0; i < parts.values.length; i++) values[i] = toValue(parts.values[i]);
    return { text: parts.text, values, want };
  };
  const toRows = ({ rows, bytes }) => {
    for (let i = 0; i < bytes.length; i++) {
      for (let j = 0; j < rows.length; j++) {
        const value = rows[j][bytes[i]];
        if (value !== null && typeof value === "object") rows[j][bytes[i]] = apply(fromBase64, Uint8Array, [value.base64]);
      }
    }
    return rows;
  };
  // `send` gets a list of queries, and `from` is the function that was called.
  const queriesWith = (send) => {
    const ask = async (queries, from) => {
      const at = {};
      captureStackTrace(at, from);
      const answer = await send(queries);
      if (answer.error !== undefined) throw new DatabaseError(answer.error, at);
      return answer.results;
    };
    const all = async (query) => toRows((await ask([toQuery(query, "all")], all))[0]);
    const first = async (query) => toRows((await ask([toQuery(query, "first")], first))[0])[0] ?? null;
    const run = async (query) => (await ask([toQuery(query, "count")], run))[0].changes;
    const batch = async (queries) => {
      const asked = [], results = [];
      for (let i = 0; i < queries.length; i++) asked[i] = toQuery(queries[i], "all");
      if (asked.length === 0) return results;
      const answers = await ask(asked, batch);
      for (let i = 0; i < answers.length; i++) results[i] = toRows(answers[i]);
      return results;
    };
    return { all: freeze(all), first: freeze(first), run: freeze(run), batch: freeze(batch) };
  };
  // Sends what it gets one after another, in the order of the calls.
  const inOrder = () => {
    let last;
    const after = async (previous, question) => {
      try {
        await previous;
      } catch {
        // Whoever asked gets it.
      }
      return await request(question);
    };
    return (question) => (last = after(last, question));
  };
  const transaction = async (run) => {
    checkNotOpen("another transaction");
    if (typeof run !== "function") throw new TypeError("a transaction needs a function, such as async (tx) => { await tx.run(...); }");
    const at = {};
    captureStackTrace(at, transaction);
    const token = {}, send = inOrder();
    let hasBegun = false, isOver = false, waiting = 0;
    const checkIsOpen = () => {
      if (isOver || open !== token) throw new Error("the transaction is over. Await everything inside it");
    };
    const queries = queriesWith(async (queries) => {
      checkIsOpen();
      const question = hasBegun ? { step: queries } : { begin: queries };
      hasBegun = true;
      waiting++;
      try {
        return await send({ db: question });
      } finally {
        waiting--;
      }
    });
    open = token;
    try {
      const result = await run(freeze(queries));
      checkIsOpen();
      if (waiting > 0) throw new Error("the transaction was undone, because its function did not await all queries");
      isOver = true;
      if (hasBegun) {
        const answer = await send({ db: { commit: null } });
        if (answer.error !== undefined) throw new DatabaseError(answer.error, at);
      }
      return result;
    } catch (error) {
      if (hasBegun && !isOver && open === token) {
        isOver = true;
        try {
          await send({ db: { undo: null } });
        } catch {
          // The first error says more, and the server undoes it anyway.
        }
      }
      throw error;
    } finally {
      // It is someone else's if this was left behind by an earlier call.
      if (open === token) open = null;
    }
  };
  const databaseWith = (isAllowed) => {
    const check = () => {
      if (!isAllowed) throw new Error('this endpoint has no "db". Declare the tables it uses, such as db: { read: ["products"] }');
    };
    const queries = queriesWith(async (queries) => {
      check();
      checkNotOpen("db");
      return await request({ db: { run: queries } });
    });
    return freeze({ ...queries, transaction: freeze(isAllowed ? transaction : async () => check()) });
  };
  const noDatabase = databaseWith(false), database = databaseWith(true);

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
    value: freeze({ log, info: log, warn, error: logError, debug }),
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
  const checkedFields = ["input", "output", "errors", "scope", "mcp", "limits", "reuse", "db"];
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
        const mentionsFetch = hasHandler && /\bfetch\b/.test(apply(toSource, handler, []));
        value = { file, name, description, method, path, access, ...checked, hasHandler, mentionsFetch, other: keys(other) };
      }
      // A plain assignment would call setters that app code put on prototypes.
      defineProperty(endpoints, i, { __proto__: null, value, enumerable: true });
    }
    return stringify({ config: app.config, endpoints });
  };

  const invoke = async (app, index, inputJson, allow, valuesJson) => {
    // An earlier call can have left one that never ends.
    open = null;
    const endpoint = app.endpoints[index][1];
    const error = freeze((code) => {
      const { errors } = endpoint;
      if (typeof code !== "string" || typeof errors !== "object" || errors === null || !hasOwn(errors, code)) {
        throw new TypeError(`"errors" does not declare ${format(code)}`);
      }
      return new DeclaredError(code);
    });
    const context = { input: parse(inputJson), error, log, sleep };
    // As in `Allow`.
    const isTest = (allow & 4) !== 0;
    const add = (name, value) => defineProperty(context, name, { __proto__: null, value, enumerable: true });
    add("db", (allow & 2) !== 0 ? database : noDatabase);
    if (isTest) {
      add("request", request);
    } else {
      const values = parse(valuesJson) ?? {};
      const names = ["env", "settings", "features"];
      for (let i = 0; i < names.length; i++) {
        const value = hasOwn(values, names[i]) ? values[names[i]] : {};
        setPrototypeOf(value, null);
        add(names[i], freeze(value));
      }
      const user = hasOwn(values, "user") ? values.user : null;
      add("user", user === null ? null : freeze(user));
      add("via", hasOwn(values, "via") ? values.via : null);
      add("track", track);
      add("fetch", (allow & 1) !== 0 ? fetch : noFetch);
      add("crypto", crypto);
    }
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
