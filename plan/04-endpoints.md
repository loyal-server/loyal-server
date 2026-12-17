# 04: Endpoints

> **Design approved 2026-12-15.**

**Goal:** a definition format that drives validation, documentation, the dashboard test UI and MCP from one source.

## Main choices

1. **Our own small `schema`, checked by the server, instead of Zod.**
   - With Zod, the rules run inside the worker, so the server would have to trust the worker's word that data was checked.
   - Zod's JSON Schema export drops custom rules (`refine`) without a warning, and fails on dates and transforms (tested with 4.6.7). Agents and the dashboard would be shown rules that differ from the real ones.
   - Ours can only express what JSON Schema can. The server refuses bad input before it uses a worker, and checks output after it has left the worker.
   - The cost is one more library to learn, and that we maintain it. Handlers can still use Zod for anything extra.
2. **Undeclared data is refused, in both directions.** Unknown input fields are an error for the caller. An output field missing from the schema fails the call, so a password hash in a database row cannot slip out. An endpoint without `output` cannot return anything.
3. **No background or scheduled jobs in v1.** `defineEndpoint` describes only endpoints, so jobs can later get a `defineJob` of their own.
4. **Environment values and secrets move into this phase.** [Flow 3](01-app-flows.md#appconfigts) describes `env`, but no phase was going to build it, and `fetch` is of little use without an API key.

## The format

```ts
import { defineEndpoint, schema } from "script-server";

export default defineEndpoint({
  name: "orders.create",
  description: "Create an order for the signed-in user.",
  method: "POST",
  path: "/api/orders",
  access: "public",
  input: schema.object({
    sku: schema.string().max(20).describe("Product code"),
    quantity: schema.int().min(1).max(100),
    note: schema.string().optional(),
  }),
  output: schema.object({ orderId: schema.string() }),
  errors: {
    unknown_sku: { status: 404, message: "There is no product with this code" },
  },
  scope: "orders:write",
  mcp: { expose: true, readOnly: false },
  limits: { seconds: 5, memoryMB: 64, bodyKB: 100, atOnce: 20 },
  async handler({ input, error, log }) {
    if (!known(input.sku)) throw error("unknown_sku");
    /* ... */
  },
});
```

- The runtime still refuses fields it does not know.
- `access` accepts only `"public"` until phase 07 adds users.
- `user` arrives in phase 07 and `db` in phase 06.

### Schemas

- Types: `string`, `number`, `int`, `boolean`, `oneOf`, `array`, `object`, `record`, `nullable`.
- Rules: `min`, `max`, `pattern`, `email`, `url`, `date`, `dateTime`, `optional`, `default`, `describe`.
- A schema is plain JSON Schema (2020-12) from the start, so there is no conversion that can lose something.
- The server accepts only the keywords that `schema` writes, and limits their depth and size. Anything else stops the app from starting.
- Patterns run on Rust's `regex`, which cannot be made to hang by a crafted text. It reads some patterns differently from JavaScript, so those are translated, or refused if they cannot be, such as lookaheads.
- `url` accepts only http and https, since `javascript:` addresses are dangerous in links.
- The server checks data while reading it and writes a clean copy, with defaults filled in. Only the copy is passed on, so a field that appears twice cannot hide anything. The copy is limited to 8 MB, since defaults can make it much longer than what was sent.
- Whole numbers end where JavaScript stops telling them apart, and the schema says so.
- `optional` and `default` are only for fields of an object. With an object schema, an empty body counts as `{}`.

### Requests and answers

| | |
|---|---|
| Input | The JSON body, or the query string for `GET` and `DELETE`. The schema decides whether `5` is a number or text. A list repeats its name, as in `?size=s&size=m`. Query strings cannot hold nested objects or null, so such an endpoint does not start. Input in the wrong place is refused, not ignored |
| Invalid input | Status 400, code `invalid_input`, and a list of `{ path, message }`. At most 20 problems. The sent values are not repeated |
| Declared error | Its own status, code and message. The message is fixed text from the definition, so it cannot leak data. The status is from 400 to 499, and codes that the server uses itself are refused. It is not logged as a failure |
| Invalid output, or any other throw | Status 500 without details. The log, tests and `dev` get the reason |

### Scopes and agents

- Scopes are declared once in `app.config.ts`, as in [flow 2](01-app-flows.md#2-expose-an-endpoint-to-agents).
- A scope's name has at least two parts, such as `orders:read`. This keeps clear of names that OAuth gives a meaning, such as `email`.
- Agents can only send objects, so an exposed endpoint needs an object as `input`, or none.
- An exposed endpoint does not start without a description and a declared scope, or if it can write but its scope is only for reading.
- This phase checks and exports these fields. Phase 10 acts on them, and phase 06 enforces `readOnly` on the database.

### Limits

- Defaults: 5 seconds, 64 MB, a 1 MB body, and half of all runtimes at once. The definition can change them, up to 60 seconds, 512 MB and 8 MB. Memory cannot go below 64 MB, since the app itself needs some. Binary data gets as much again.
- Since phase 05, each client can make 300 calls a minute to an endpoint, or what its `perMinute` says.
- An endpoint with its own memory limit cannot use a runtime prepared in advance. Each call starts one, which took about 0.6 ms with a small app and takes longer with a large one.
- Above `atOnce`, up to 256 calls wait, for at most 5 seconds. The others get status 503, like when the whole server is full.
- A call keeps its place until the worker is done with it, even if the caller has left. Otherwise, opening and closing connections would get around the limit.

### Reuse

`reuse: true` keeps the runtime for the next call of the same endpoint (decision 27). Other endpoints never get it. It is replaced:
- after an error that is not declared, or a broken limit
- if the handler left something running, which could otherwise go on during someone else's call
- if more than half of its memory is in use
- after 1,000 calls

On an M3 Max, a small endpoint answered about 88,700 calls a second with `reuse` and 13,400 without. At 2,000 a second there is nothing to gain: 99% finished within 0.5 ms without it, and 1.7 ms with it. So it is only worth it for endpoints that use up the processor.

## Typed client

```ts
import { call } from "script-server/client";
const { orderId } = await call("orders.create", { sku: "A1", quantity: 2 });
```

- Types come from the endpoint files through `import type`, so editors notice a change at once. No server code reaches the browser. A trial with TypeScript 7 caught wrong names, inputs and outputs.
- `.script-server/` lists the endpoint files. Every command updates it, and so does `dev` when a file is added.
- The browser sends `POST /_app/call/<name>` with JSON, for every method. The same checks apply as on the endpoint's own path. Pages therefore do not contain a list of all endpoints, which would also name those for admins. Rules in a reverse proxy that block an endpoint's path must block this one too.
- An endpoint has types for its callers only if it uses `defineEndpoint`.
- `app.call` in tests gets the same types, but uses the endpoint's own method and path. `// @ts-expect-error` marks input that is wrong on purpose.
- TypeScript does not notice every extra field that a handler returns, for example from a variable. The server still refuses it.
- A failed call throws a `CallError` with `code`, `status`, `message` and `problems`. Without a connection, the code is `unreachable`.
- Front ends with their own build import the same client from `.script-server/call.js`.

## What handlers can use

| | |
|---|---|
| `log` | As now, limited in size |
| `fetch` | Declared hosts only. Returns `status`, `headers`, `text()`, `json()` and `bytes()` |
| `crypto` | Random bytes and UUIDs, SHA-256 and SHA-512, HMAC, and comparing in constant time |
| `env` | The values declared in `app.config.ts` |
| `sleep` | As now. `Date` and `Temporal` give the time |

They are arguments of the handler, not globals. Top-level code runs once per server start and is shared by every request (decision 32), so it gets none of them. npm packages that expect a global `fetch` do not work unless they accept one as an option.

### `env`

- The server reads declared values from its environment at startup, and refuses to start if one is missing. `dev` and `test` also read `.env`.
- Values are never part of the build or the app's snapshot. The worker gets them with each call.
- `check` and `build` do not need them.
- Every endpoint gets all values. Any npm package that an endpoint uses could read them, but can only send them to declared hosts or return them in declared output.
- A value is `{ secret: true }`, `{ public: true }` or `{}`. `env` has types, so a misspelled name is a type error. An empty value counts as missing.
- The real environment comes before `.env`. While `dev` runs, saving `.env` loads the new values.
- The log, and the errors that `dev` and tests show, have `[PAYMENTS_KEY]` where the secret would be. `check` and `build` fail if the value of a secret is in any file of the app. Both are for accidents, and ignore secrets shorter than 8 characters.
- Values marked `public` reach the front end too. See [phase 05](05-http-server.md#public-environment-values).

### `crypto`

`randomBytes`, `randomUUID`, `sha256`, `sha512`, `hmacSha256`, `hmacSha512` and `timingSafeEqual`. They take text or bytes, return at once, and give bytes, which have `toHex()` and `toBase64()`. They run inside the worker, with the same library that `fetch` uses for TLS. An empty HMAC key is refused, since it is most likely a missing value. Passwords need a slow hash, which comes with user accounts.

### `fetch`

The server makes the request, never the worker (decisions 25 and 28).

```ts
fetch: {
  allow: ["api.payments.example", { host: "localhost:9000", private: true }],
},
```

- An entry is one exact host, with a port if it is not 443. There are no wildcards.
- HTTPS only, except for entries marked `private`.
- The server looks up the address, checks it, and connects to that same address. Private, local, link-local and cloud metadata addresses are refused unless the entry is marked `private`. This covers IPv4 addresses written inside IPv6 ones.
- Every redirect goes through all checks again. `Authorization` and `Cookie` are dropped when the host changes. At most 5 redirects.
- Proxy settings from the environment are ignored.
- At most 1 MB sent, 8 MB received and 16 requests waiting per call. Time counts towards the endpoint's limit, and ending the call cancels its requests.
- All calls together can hold 128 MB. Past that, `fetch` fails instead of using up the server's memory.
- Only the server sets headers such as `Host` and `Content-Length`. Options that we do not support, such as `signal`, are refused.
- `text()` and `json()` need UTF-8. For anything else there is `bytes()`.
- Certificates are checked against Mozilla's list, which is part of the program. It works on systems without any, but a company's own certificates are not supported, and the list is only as new as the build.
- Every request opens a new connection, with HTTP/1.1. That costs a few round trips each time. Reusing connections can come later.
- In tests, `fetch` fails unless the test supplies the answer, with `app.onFetch((request) => ({ status: 201, json: { ... } }))`. The allowlist applies there too.
- `check` and `build` warn when a `readOnly` endpoint uses `fetch`. They look for the word in the handler, so they miss a handler that passes everything on to a function elsewhere.

## Steps

Each ends with something that runs:

1. **Schemas.** `schema`, its types, and validation of input and output in the server. `orders` uses them, and a failed check names the field. *Built 2026-12-15. Tested on macOS and Linux arm64.*
2. **The rest of the format.** Declared errors, scopes, `mcp`, query strings, and `script-server check --json`, which exports the registry. *Built 2026-12-16. Tested on macOS and Linux arm64.*
3. **Typed client**, for the front end and tests. *Built 2026-12-16. Tested on macOS, also in Chrome, and on Linux arm64. Not tried in a real Vue or Svelte project.*
4. **Limits and reuse** per endpoint. *Built 2026-12-16. Tested on macOS and Linux arm64.*
5. **`fetch`**, with tests that try to get around the list. *Built 2026-12-16. Tested on macOS, also with real sites, and on Linux arm64.*
6. **`env` and `crypto`.** *Built 2026-12-16. Tested on macOS and Linux arm64.*

## Done when

- The example app has several endpoints, including one that fails validation and one that exceeds its limits.
- The registry can be exported as JSON.
- Tests cover attempts to bypass the `fetch` allowlist.
- A worker that lies about its output cannot get undeclared data to the caller.
