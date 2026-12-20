# After v1: Wasm, policy and dependency views

> **Planned 2026-12-19.** Nothing here is built until the initial build is done.

**Goal:** developers can ship Wasm libraries in their client, with a browser policy that fits them. Operators can see, and in limited ways change, what the server allows. All of it is added after 1.0 without breaking a v1 app.

## What exists today

- `Browser::headers` in `crates/runtime/src/browser.rs` always allows `'wasm-unsafe-eval'` in `script-src`, so Wasm already runs in the browser. Apps without Wasm get that permission too.
- `client/public/` is copied as it is, and `site.rs` already answers Range requests and ETags.
- The build's asset list (`crates/build/src/assets.rs`) has no `.wasm` or model files.
- `crates/runtime/src/settings.rs` lets an operator change values in the data folder while the server runs. Changes are audited, and the dashboard edits them through `admin/changing.rs`.
- A bundle has a format byte and a small `app.json` (`crates/bundle/src/lib.rs`). New files can be added to it without changing the format.
- There is no CORS (`docs/not-supported.md`), and the dashboard shows no policy or dependencies.

## Scope

### Wasm in the browser

- Add `wasm` to the build's asset extensions, so an import gets a content hash and a public path. Serve it as `application/wasm`, and compress it like other build output (`compress.rs` already does).
- Make `'wasm-unsafe-eval'` conditional: only when the build finds a `.wasm` file in the client output. This tightens the default for apps without Wasm.
- Server-side Wasm stays a spike, not a promise. See "Points to settle".

### Drop-in libraries

The aim is that these work in an app with a documented recipe: FFmpeg.wasm, Tesseract.js, resvg-wasm, MediaPipe, ONNX Runtime Web and TensorFlow.js, and the developer's own Rust or C graphics and DSP code. There is no plugin system.

- **Assets.** Add `wasm`, `onnx`, `tflite`, `task`, `traineddata` and `mjs` to the asset list, with MIME types. Libraries that compute their own file names use `client/public/`. Test whether the built-in bundler handles `new URL('./x.wasm', import.meta.url)` (decision 34).
- **Opt-in isolation.** `browser.isolation: true` sends `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: credentialless` (with `require-corp` as the fallback), in the runtime and in `dev-runtime`. Multi-threaded FFmpeg, ONNX Runtime threads and shared buffers for audio need it. It is off by default, since today's `same-origin-allow-popups` cannot give isolation. `check` warns when it conflicts with entries in `browser.images` or `browser.frames`, or with sign-in that uses popups. Confirm first whether sign-in uses popups; no popup code was found in `crates/runtime/src/auth/`. FFmpeg and ONNX have single-threaded modes that need nothing.
- **CSP.** Recipes self-host everything, so the default CSP stays strict and no CDN is enabled. A spike finds out whether `blob:` is needed in `script-src` for the FFmpeg and ONNX loaders.
- **Recipes.** One page each in `docs/wasm/`: `ffmpeg.md`, `tesseract.md`, `resvg.md`, `mediapipe.md`, `onnx-tfjs.md` and `custom.md`. Each lists the files to copy into `client/public/`, the settings that replace CDN defaults, what the CSP and isolation must allow, and the library's license. Each has a route in the example app and a test that loads it under the real CSP. A `loyal-server add` command that copies the files from `node_modules` is a later option, only if the recipes turn out repetitive.
- **Size and licenses.** Some FFmpeg core builds include GPL parts; check before a recipe states a license. Measure the executable and its download with a 30 MB core and a model in it.

### Dependency inventory

- The build writes `deps.json` into the bundle. For each npm package in the server or client bundle it lists name, version, integrity hash, license and size, and which endpoints or pages import it. It also lists every `.wasm` file with its hash and size, and flags large ones.
- It is collected by a bundler plugin next to `Importers` in `crates/build/src/bundler.rs`. `app.json` and the format byte do not change. A bundle without `deps.json` is shown as "built before inventories existed".
- It is read-only. Dependencies are compiled in, so the dashboard cannot remove one.

### Policy screens in the dashboard

- Read-only views of the effective CSP, the fetch allowlist, the CORS origins and the inventory, through new `/api/policy` and `/api/dependencies` beside `admin/reading.rs`, for every admin role.
- Every answer carries a `server` field, so a root server of [nested servers](nesting.md) can later show its children on one page.
- A kill switch turns a fetch host off. It only tightens, so it needs no opt-in.

### CORS

- Off by default. A new optional `cors` key in `app.config.ts`, checked like `browser`: exact origins, no wildcards, `https` only, and `localhost` only with `private`, as `fetch.allow` does.
- The origins live in the data folder through the settings mechanism, so each environment has its own, and operators edit them in the dashboard and CLI.
- Only the endpoints the config names get CORS headers, and only for requests with a bearer token. Cookie sessions never do, and `Access-Control-Allow-Credentials` is never sent. This keeps the JSON-only body rule and cookie checks in `http.rs` valid.
- Preflights are answered from the allowed list and are rate limited like other calls.

### Overrides, chosen by the developer

- `admin.overrides: "off" | "owner"`, default `"off"`. With `"owner"`, an owner-role admin can add a fetch host or a CSP source while the server runs.
- Each override is audited, shown in a dashboard banner, and expires. The expiry is 24 hours by default and set by the developer.
- An override must pass today's checks: no wildcards, and never `features`.
- With `"off"`, no call can loosen anything. Turning `"owner"` on moves trust from code review to the admin account, and the threat model says so.

### CSP reports

- A report endpoint adds one to a counter for the violated directive, in the existing telemetry (`crates/data/src/telemetry.rs`). It stores no URLs and nothing about visitors. It has the size and rate limits of other calls without a user.
- The policy screen shows the counts, so an operator sees what a stricter policy would break.

## Main choices

These become decisions 82 to 88 in [00-decisions.md](../00-decisions.md) when the work starts.

| # | Decision | Why |
|---|---|---|
| 82 | Wasm is **browser-side only**. Server-side Wasm is a spike | Whether it fits snapshots and limits is not known |
| 83 | The dashboard **may tighten at runtime, and loosens only through an opt-in the developer sets in code** | Staging and production keep one reviewed policy (decision 11) |
| 84 | **CORS is opt-in, per endpoint, for tokens only**, with origins edited per environment | Cookies never cross sites (decision 42) |
| 85 | The **dependency inventory is read-only** and built into the executable | It is compiled in, so removing one is a rebuild |
| 86 | **CSP violations are counted, not stored** | Visitors' URLs stay out of the data folder |
| 87 | This work is **additive**: new keys are optional and default to v1 behavior, and the bundle format byte does not change | Stability after 1.0 (decision 78) |
| 88 | **Policy and inventory answers name their server** | One root dashboard can later cover nested servers |

## Points to settle

- The default expiry of an override. 24 hours is proposed, and the owner confirms it.
- Whether a `.wasm` inside `node_modules` of the server bundle is refused by the pure-JS rule of decision 7, and what the build says about it.
- Server-side Wasm: whether a compiled module fits the V8 snapshot of decision 32, and whether its memory counts against the worker's limit (decision 26). Measure before promising anything. Server-side resvg for share images is the strongest reason to try.
- Whether CORS preflights are rate limited per origin or per client.
- Whether `blob:` is needed in `script-src`, and whether sign-in uses popups.

## Done when

- The example app imports a small `.wasm` in its client and runs it under the default CSP. The same app without one gets a CSP without `'wasm-unsafe-eval'`.
- Each recipe's route in the example app works under the real CSP, in `dev` and in the built executable.
- A page on another origin reads an endpoint with a token when its origin is allowed. It is refused when the origin is not allowed, when a cookie is used, and when the config has a wildcard.
- The dashboard lists every dependency of the example app with its hash, and a test fails if a package in the bundle is missing from the inventory.
- With `admin.overrides: "off"`, no call can add a host or source. With `"owner"`, an override is audited, shown, and gone after its expiry.
- A forced CSP violation raises a counter, and no URL appears in any file of the data folder.
- The docs say it: the threat model, the "No CORS" line of `docs/not-supported.md`, the reference made from the code, and the stability policy's list of keys.
