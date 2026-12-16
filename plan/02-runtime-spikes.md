# 02: Runtime spikes

**Goal:** prove the risky assumptions with small throwaway programs. If one fails, change the plan before building on it.

| Spike | Question | Needs |
|---|---|---|
| [A. Engine](#a-engine) | Can we run an endpoint on `deno_core` with only our own host functions? | nothing |
| [B. Limits](#b-limits) | Can we stop bad code without hurting other requests? | A |
| [C. Process layout](#c-process-layout) | Where do HTTP, auth, databases and JS live, and what does separating them cost? | A |
| [D. OS sandbox](#d-os-sandbox) | If JS takes over its process, what can it reach? | C, Linux machine |
| [E. Executable](#e-executable) | Can we attach an app to a prebuilt binary that still runs and signs? | nothing |
| [F. Agent sign-in](#f-agent-sign-in) | Does flow 1 work in Claude as written? | public HTTPS address for part of it |

Order: A, then B and C, then D. E and F are independent and can run at any time.

## Ground rules

- Code goes in `spikes/` at the repo root, as its own Cargo workspace with one crate per spike. Nothing in the product may import it.
- Pin exact versions and commit the lockfile. Checked on 2026-12-15: `deno_core` 0.414.0, `libsui` 0.16.4, `landlock` 0.4.8, `seccompiler` 0.5.0, `rmcp` 3.15.0.
- Skip polish, but automate every pass check so it can be re-run after a `deno_core` upgrade.
- Record each outcome in `spikes/RESULTS.md`: pass or fail, numbers, machine, surprises, and what changes in the plan.

## Setup needed

| Need | For | Suggestion |
|---|---|---|
| Linux machine with a recent kernel | D, and Linux runs of C and E | An Ubuntu virtual machine on the development Mac, using Lima. x64 can wait for CI. |
| Load generator | C | `oha` |
| Apple Developer ID | Notarization in E | Not blocking. Test ad-hoc signing first and notarize later. |
| Public HTTPS address | The claude.ai part of F | A temporary tunnel to the spike, with fake data only |

## A. Engine

**Passed on 2026-12-15.** See [the results](../spikes/RESULTS.md#a-engine-pass).

**Build:** a program that starts `JsRuntime` with one extension, loads a pre-bundled endpoint from memory, calls its handler with JSON, awaits the promise and prints the JSON result.

1. Bundle a small TypeScript endpoint by hand with any bundler. Bundler choice belongs to phase 03.
2. Add two host functions: a synchronous `log` and an asynchronous `sleep`.
3. Supply a module loader that refuses every import.
4. Close off what `deno_core` provides by default. It registers built-in operations that we did not ask for, including `op_print`, `op_read`, `op_write`, `op_resources`, `op_panic`, `op_eval_context` and `op_import_sync`. Try the extension `middleware` hook to disable what we don't need, and remove the `Deno` global before app code runs.
5. Create the runtime from a startup snapshot and compare startup time with and without it.

**Pass when:**
- The endpoint returns the right result, including when it throws or rejects.
- A script that walks everything reachable from `globalThis` and from caught errors finds only names on a written allowlist. That list becomes a permanent test.
- App code cannot crash the process by calling a built-in operation such as `op_panic`.
- `eval` and `new Function` are disabled, or a reason to keep them is recorded.

**If it fails:** use `rusty_v8` directly, which gives full control but means writing our own event loop.

**Also record:** build time, binary size, and how much code touches `deno_core`. The 0.414.0 manifest also has a `quickjs` feature beside `v8`. Build spike A with it once. If it works, risk 1 has a cheaper fallback than expected.

## B. Limits

**Partly passed on 2026-12-15.** Limits inside the process contained 42 of 50 attacks. The other 8 can only be stopped by killing the process. See [the results](../spikes/RESULTS.md#b-limits-partly-passed-so-app-code-needs-its-own-process).

**Build:** extend A to run several runtimes, one per thread, with steady good traffic on some while one receives each attack below.

| Attack | Expected control |
|---|---|
| `while (true) {}` | Watchdog thread calls `terminate_execution` |
| Endless promise chain, which never blocks but never finishes | Same watchdog, measuring total request time |
| A single very slow regular expression | Same watchdog. Confirm it interrupts the regex engine. |
| Growing arrays and strings | Heap limit with `add_near_heap_limit_callback` |
| One very large `ArrayBuffer`, and many small ones | Probably **not** covered by the heap limit, since that memory sits outside the V8 heap. Likely needs a custom allocator. |
| Deep recursion | Normal JS error, no crash |
| `Atomics.wait` | Watchdog, or remove `SharedArrayBuffer` |
| A promise that never settles | Request deadline |

The heap callback must raise the limit slightly while terminating, or V8 can abort the whole process. Discard a runtime after any forced stop instead of reusing it.

**Pass when:**
- Every attack fails only its own request, with a clear error.
- The process survives 1,000 mixed attacks in a row with stable memory.
- Good traffic on other threads sees no failed requests.

**If memory attacks can still kill the process:** JS must run in a separate process that can crash and restart, which feeds into C.

## C. Process layout

**Passed on 2026-12-15.** Separate processes add well under a millisecond. See [the results](../spikes/RESULTS.md#c-process-layout-pass).

**Spike B settled the main question:** some app code can only be stopped by killing its process, so HTTP and app code cannot share one. Together is measured only as a baseline. This spike now decides the details of Apart.

A V8 exploit gains whatever its process holds. If HTTP, auth and JS share a process, that includes password hashes, agent tokens and the `fetch` allowlist itself. This spike measures what avoiding that costs.

**Build** both, behind the same HTTP interface:

1. **Together:** one process for HTTP, databases and JS, plus a small supervisor that restarts it.
2. **Apart:** a server process owns HTTP, auth, databases and outgoing `fetch`. JS worker processes hold nothing and ask the server for everything over a Unix socket.

Endpoints to measure: return a constant, validate input and return it, run one SQLite read, run five SQLite reads in sequence. Compare with the same endpoints on plain Node.

**Also test** one request at a time per runtime against several interleaved, and fresh runtimes against reused ones. Reused runtimes keep module-level state between requests, so an app bug could leak one user's data to another. Spike A started a fresh runtime in 0.7 ms, so test one fresh runtime per request as the preferred default.

**Pass when:**
- Throughput, p50 and p99 latency, and memory per worker are recorded for every combination.
- A layout, a concurrency rule and a reuse rule are chosen with the numbers beside them.

**Also decide for Apart:**
- **Runtimes per worker process.** Killing a worker fails every request in it. One runtime each is safest, and more saves memory. V8 allows only one live runtime per thread.
- **Spare workers.** How many to keep started, and how long a replacement takes after a kill.
- **When to kill.** Suggest when a worker misses its time limit by 250 ms.

**If Apart more than doubles p99 latency on the five-read endpoint:** try batching database calls or shared memory. Going back to Together is no longer an option.

## D. OS sandbox

> **Passed on 2026-12-15** on Linux arm64, and macOS can do it too. An attacker who escapes V8 can still send the server any message a worker may send, so the server must check them all. x64 is untested. It also worked in Podman containers. See [results](../spikes/RESULTS.md#d-os-sandbox-pass).

**Build:** take the JS worker from C and restrict it before any app code loads.

- **Linux files:** Landlock, allowing nothing in the Apart layout, or only the data folder in Together.
- **Linux system calls:** seccomp, blocking program execution, new network sockets in Apart, and debugging other processes.
- **Linux memory:** a cgroup limit per worker. Spike B saw over 1 GB used for a moment despite a 64 MB heap limit.
- **macOS:** document what is practical. Treat macOS as a development platform if there is no supported equivalent.

Watch for:
- V8 needs threads and changes memory protection while compiling, so a filter that is too strict breaks it. Run B's good traffic under the filter.
- Both thread and process creation can use `clone3`, whose flags seccomp cannot inspect. The usual answer is to report it as unsupported so the C library falls back to `clone`.
- Restrictions apply per thread, so set them before other threads start.
- Older kernels lack some Landlock features. Decide whether to refuse to start or warn.

**Test from native code**, not JS: add a debug-only host function that tries each forbidden action directly. This imitates an attacker who has already escaped V8.

**Pass when:** on Linux, native code in the worker cannot start a program, read `/etc/passwd`, read the system database, or open an outside connection in Apart, while normal endpoints still work.

**If it fails:** the threat model in decision 3 has to be weakened in writing, or the worker needs a stronger boundary.

## E. Executable

> **Passed on 2026-12-15** on arm64. One file, starts in milliseconds at any app size, and Linux can build the macOS version. Notarization, x64 and a clean Mac are untested. See [results](../spikes/RESULTS.md#e-executable-pass).

**Build:** a runtime binary that looks for an attached app and serves it, and a separate tool that attaches one. Try `libsui` first. Deno's team maintains it for this purpose, and it supports Linux, macOS and Windows formats.

1. Attach a 1 MB app, then a 200 MB app.
2. Attach to the macOS and Linux binaries from macOS, and to the Linux binary from Linux.
3. Attaching invalidates the macOS signature, and Apple silicon refuses to run a binary with a bad one. Re-sign with an ad-hoc signature, then find out whether a Linux CI machine can do that too.
4. Change one byte of the attached app. Startup should detect it from the content hash.
5. Run the Linux build on an older distribution to find the oldest supported glibc.

**Pass when:**
- The output runs on a machine with no developer tools.
- `codesign --verify --strict` succeeds on macOS.
- Startup time does not grow noticeably with app size, so files are read on demand and not copied to memory.
- Base binary size is recorded.

The content hash catches damage, not an attacker, who could change the hash too. Real protection comes from signatures and published checksums.

**If it fails on macOS:** ship the app as a file beside the runtime inside an app bundle there. Linux keeps the single file.

**Later:** repeat with a Developer ID and notarize before phase 11.

## F. Agent sign-in

> **Works locally as of 2026-12-15**, using an agent built on `rmcp`'s client. Not tried in Claude Code or claude.ai, because that means changing Claude's settings or publishing the test app. See [results](../spikes/RESULTS.md#f-agent-sign-in-works-locally-not-tried-in-claude).

**Build:** a fake my-app with two hard-coded users, two tools (`orders.list` and `orders.create`), an in-memory OAuth server and the consent screen from [flow 1](01-app-flows.md#1-connect-an-agent). Use `rmcp` for the protocol, to learn whether it suits us. No V8 needed.

**What Claude needs**, from Anthropic's [authentication](https://claude.com/docs/connectors/building/authentication) and [step-up](https://claude.com/docs/connectors/building/lazy-authentication) docs:

- A `401` with a `resource_metadata` pointer starts sign-in. The `resource` value must match the address the user typed exactly.
- PKCE with S256, advertised in the metadata.
- Claude chooses Client ID Metadata Documents only if the server advertises both `client_id_metadata_document_supported: true` and `none` in `token_endpoint_auth_methods_supported`. Otherwise it falls back to dynamic registration. Start with metadata documents only.
- Redirects: exactly `https://claude.ai/api/mcp/auth_callback` for the hosted apps. For Claude Code, `/callback` on `localhost` or `127.0.0.1` with any port.
- The consent screen must show the redirect's hostname.
- Refresh tokens rotate. Failed refreshes return `invalid_grant`.
- Asking for more access: return `403` with `error="insufficient_scope"` and a `scope` listing **everything** the user should end up with, not only the missing scope.

**Run flow 1** in Claude Code against localhost, in claude.ai through the tunnel, and in our own agent harness once it exists:

1. Connect with read access only, and list orders.
2. Ask to place an order. Confirm the consent screen appears, approve, and see whether the order completes without asking the agent again.
3. Repeat step 2 but decline. The agent should explain, not loop.
4. Remove write access, then disconnect, checking the next call each time.
5. Let an access token expire and confirm it refreshes unnoticed.
6. Grant fewer scopes than requested and confirm the client accepts it.
7. Point a client ID at a private network address. The server must refuse to fetch it.

**Expect a difference between clients.** Anthropic's docs say Claude asks the user to re-authorize and then retries the call. The [Claude Code docs](https://code.claude.com/docs/en/mcp) instead describe the call failing with a message naming the scope, after which the user signs in again through `/mcp`. Both are acceptable. Record what really happens and correct flow 1 to match.

**Pass when:** steps 1-7 work in Claude Code and claude.ai, allowing for that difference.

**If asking for more access fails in claude.ai:** show write permissions on the first consent screen, still unticked, and have users reconnect to add them.

## Done when

- `spikes/RESULTS.md` covers all six, with every "pass when" item answered.
- These are recorded in [00-decisions.md](00-decisions.md): process layout, concurrency and reuse rules, supported platforms and oldest glibc, embedding method, and whether to use `rmcp`.
- Risks 1 to 4 in [risks.md](risks.md) are updated with what was learned.
- Phases 03, 04, 05 and 10 are corrected where results contradict them.
