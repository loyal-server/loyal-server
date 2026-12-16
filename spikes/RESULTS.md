# Spike results

Throwaway code for [phase 02](../plan/02-runtime-spikes.md). Nothing in the product may import it.

## A. Engine: pass

2026-12-15. Apple silicon Mac (14 cores, 36 GB), `deno_core` 0.414.0, V8 158, Rust 1.100.1.

We can run a bundled TypeScript endpoint on `deno_core` with only our own host functions. About 300 lines, all `deno_core` use in one file.

### Run it

```
cd spikes
cargo test
cargo run -- run engine/fixtures/orders.create.js '{"sku":"A1","quantity":3}'
```

After editing `fixtures/src/`, rebuild the bundle from `spikes/engine`:

```
npx esbuild@0.25.0 fixtures/src/orders.create.ts --bundle --format=esm --target=esnext --outfile=fixtures/orders.create.js
```

### Pass checks

| Check | Result | Test |
|---|---|---|
| Right result, including throws and rejections | Pass | `attacks.rs` |
| Only allowlisted names are reachable | Pass. 1,031 paths recorded in `tests/surface.txt` | `surface.rs`, `surface_snapshot.rs` |
| App code cannot crash the process through a built-in operation | Pass | `operations_are_disabled_even_if_reached` |
| `eval` and `new Function` are disabled | Pass, including the async and generator forms | `text_cannot_become_code` |

The recorded surface was compared with a plain V8 context in Node 26. The only additions are our host functions, newer V8 built-ins, stack trace objects and `import.meta.resolve`, which our loader refuses.

### Numbers

| Measure | Result |
|---|---|
| Start a runtime, lock it down, load the app, from a snapshot | 0.73 ms p50, 0.91 ms p99 |
| The same without a snapshot | 2.35 ms p50, 3.44 ms p99 |
| Call a small endpoint on a running runtime | 1.9 µs p50, 3.5 µs p99 |
| Binary | 65 MB |
| Snapshot | 0.7 MB |
| First debug build, including a prebuilt V8 | 26 s |

These are single-threaded, with no HTTP, database or validation. The tiny handler makes the call time a floor, not a forecast.

### Surprises

1. **Replacing a built-in leaked a host function.** `deno_core` runs async operations with `operation.call(...)`. App code that replaced `Function.prototype.call` received the raw operation. We now lock that property. The test wraps every replaceable built-in, and fails if the lock is removed.
2. **Disabling every `deno_core` operation breaks it.** Seven must stay on: three at startup, three for the event loop, one while building a snapshot. `ALLOWED_OPS` in `lib.rs` names them.
3. **A missing operation can hide the app's real error.** Background failures first showed up as "op is disabled". A test now covers this.
4. **Disabled operations go quiet.** They throw at first, then return `undefined` once V8 optimizes the call. Safe, but do not rely on seeing an error.
5. **V8 aborts the process** if it builds a snapshot and also starts a runtime without one. Build snapshots in a separate process at build time.
6. **`queueMicrotask` comes from `deno_core`**, not V8. We replaced it with our own.

### QuickJS

Tried once, with `deno_core`'s `quickjs` feature and a temporary `cmake`. It ran the endpoint unchanged in a 9 MB binary. It is not a usable fallback today: its backend (`v8x`) is a release candidate, starting many runtimes in one process crashed, and app code could still turn text into code through `log.constructor(...)`. The surface map and replaced built-ins tests stopped with errors, so those are unknown. Worth another look if V8 upgrades become painful.

### What this changes

- **A fresh runtime per request may be affordable**, at under 1 ms. Spike C should test it as the default, since it prevents state leaking between users.
- The build toolchain must create the snapshot in its own process.
- `surface.txt` and the attack tests should move into the product, and run on every `deno_core` upgrade.

### Not covered

Time and memory limits (B), cost across processes and cores (C), and what happens after a V8 exploit (D). An endless loop in an endpoint still hangs this program.

## B. Limits: partly passed, so app code needs its own process

2026-12-15, same machine and versions. Limits: 500 ms per call, 64 MB of heap, 64 MB of buffers.

Limits inside one process stop nearly everything, but not all of it. Some single calls to V8 built-ins cannot be interrupted, so **app code must run in a process we can kill**. This settles the main question of spike C.

### Run it

```
cd spikes
cargo test --release -p spike-limits
cargo run --release -p spike-limits -- attack regex
cargo run --release -p spike-limits -- soak 1000
```

### Pass checks

| Check | Result |
|---|---|
| Every attack fails only its own request | **No.** 42 of 50 are contained. The other 8 need the process killed. |
| The process survives 1,000 mixed attacks with stable memory | Pass, up to 5,000. Memory stays level at about 1.5 to 2.5 GB under constant attack. Excludes those 8. |
| Good traffic on other threads sees no failures | Pass. 601,131 good requests beside 5,000 attacks, none failed, slowest 28 ms. |

### What cannot be stopped

V8 only notices a stop request at certain points, and some built-ins never reach one:

```js
Array.prototype.includes.call({ length: 2 ** 53 - 1 }, 1)
```

`includes`, `indexOf`, `lastIndexOf`, `reverse`, `copyWithin` and `join` were all still running when we killed them after 20 seconds, and would probably never finish. Filling or creating an array of 2^27 items or more does stop, but 4 to 6 seconds late. Replacing these built-ins with safe versions is not a fix, since we could not be sure of finding them all.

A test checks that these still need killing, so a V8 improvement will show up.

### What it took to contain the rest

1. **The watchdog must keep firing.** After the first stop, `deno_core` formats the error, which can call the app's `Error.prepareStackTrace` and hang again.
2. **The heap limit needs 4 GB of spare room while stopping.** V8 aborts the process if one allocation does not fit, and one string or array can exceed 1 GB. With only 64 MB spare, four attacks killed the process.
3. **Buffers need their own budget**, through a custom allocator, as expected.
4. **Resizable buffers skip that allocator.** They reached 8.5 GB in half a second. We now refuse them.
5. **Our own `log` function was a hole.** It let an app use 10 GB. Every host function needs its own limit. Logs past 1 MB are now dropped and counted.
6. **A stopped runtime is discarded**, never reused.

### Numbers

| Measure | Result |
|---|---|
| Added cost per call | about 1 µs (1.9 to 2.9 µs) |
| Start a fresh runtime with limits | 0.80 ms p50 |
| Time to stop an endless loop | 503 to 505 ms for a 500 ms limit |
| Highest memory for one contained attack | about 1.3 GB, for a moment |
| Highest memory with four attacks at once | about 4 GB |

### What this changes

- **Spike C:** running HTTP and app code together is ruled out. The questions left are how many runtimes share a worker process, and how to keep spare workers ready.
- **Memory limits must also come from the operating system.** A 64 MB heap limit still allowed peaks over 1 GB, and `Intl` objects used about 700 MB outside the heap before the time limit stopped them. This joins spike D.
- **One live runtime per thread.** V8 panicked with two open on one thread.
- **Phase 04:** every host function needs a limit on size and on count.

### Not covered

Linux, the cost of separate processes, and limits on database or network work, which do not exist yet.

## C. Process layout: pass

2026-12-15, same machine and versions (10 fast cores, 4 slow). Load from `oha` 1.17 on the same machine, so treat these as comparisons, not as what a real server would reach.

Separate worker processes add well under a millisecond, start in about 5 ms, and can be killed and replaced with almost no effect on other requests.

### Run it

```
cd spikes && cargo build --release
./target/release/spike-layout db /tmp/orders.db
python3 layout/bench.py /tmp/orders.db
cargo test --release -p spike-layout
```

### Pass checks

| Check | Result |
|---|---|
| Throughput, latency and memory recorded | Pass, below |
| p99 for five database reads no more than double | Pass: 1.75 ms apart, 1.65 ms together |
| Layout, concurrency rule and reuse rule chosen | Pass, below |

### Numbers

"4 x 16" means 4 worker processes with 16 runtimes each. CPU is the total across all processes, per request.

| Setup | Constant, max req/s | CPU per request | Five reads, max req/s | 20 ms wait, max req/s | Memory |
|---|---|---|---|---|---|
| Node 26, 4 processes, no sandbox | 132,000 | 21 µs | 74,600 | 2,950 | 405 MB |
| Together, 4 runtimes | 93,600 | 53 µs | 43,200 | 185 | 44 MB |
| Apart, 4 x 1, reused | 59,100 | 81 µs | 13,200 | 183 | 135 MB |
| Apart, 4 x 16, reused | 78,300 | 116 µs | 24,100 | 2,860 | 494 MB |
| **Apart, 4 x 16, fresh per request** | **12,100** | **1,100 µs** | **9,100** | **2,830** | **405 MB** |
| Apart, 4 x 1, 16 overlapping | 122,500 | 47 µs | 42,900 | 2,800 | 161 MB |

Latency at a steady 2,000 requests a second:

| Setup | Constant, p50 / p99 | Five reads, p50 / p99 |
|---|---|---|
| Node | 0.38 / 1.29 ms | 0.48 / 1.33 ms |
| Apart, 4 x 16, reused | 0.58 / 1.63 ms | 0.71 / 1.42 ms |
| Apart, 4 x 16, fresh per request | 0.21 / 0.35 ms | 0.53 / 0.73 ms |

The fresh runtime is ready before its request arrives, so at moderate load it costs CPU, not waiting time. The limit is about 900 requests a second per core.

### Killing a hung worker

Five uninterruptible calls, one after another, during 2,000 good requests a second:

| | 1 runtime per process | 16 per process |
|---|---|---|
| Hung call answered with 503 after | 0.75 s | 0.75 s |
| Good requests failed, of about 12,000 | 0 | 6 |
| Good requests, p99 | 1.17 ms | 1.22 ms |
| Spare takes over in | about 10 µs | about 10 µs |

A worker process starts, loads the app and reports ready in about 5 ms.

### Choices

- **Layout:** apart. The server owns HTTP and the database. A worker gets one private socket per runtime, an empty environment, and is not told where the database is.
- **Concurrency:** one request at a time per runtime, with many runtimes per process. Start with 16 per process, at roughly 5 MB each.
- **No overlapping requests**, although they are fastest. Requests would share module state, a background error cannot be traced to the request that caused it, and stopping one stops them all.
- **Spares:** one loaded spare is enough at a 5 ms start time.
- **Kill** when a worker misses its time limit by 250 ms.
- **Reuse:** a fresh runtime per request by default, with reuse as an opt-in for busy endpoints that keep no user data in module state.

### Surprises

1. **Waiting is the real limit on concurrency.** With one request per runtime, four runtimes handle only 185 requests a second if each waits 20 ms. Calls to outside services will make this common, so the number of runtimes matters more than the number of cores.
2. **Five reads cost five round trips.** This is where apart loses most: 276 µs of CPU against 102 µs. A way to send several queries at once would recover much of it.
3. **Almost all of a fresh start is inside `deno_core`:** 0.60 ms of 0.67 ms. Our lockdown and the app are cheap, so there is little for us to optimize.

### What this changes

- Phase 05 needs a limit on concurrent calls per endpoint. Otherwise one endpoint that hangs can take every runtime, and repeated hangs keep killing workers.
- Phase 06 should offer batched queries.

### Not covered

Linux, writes and transactions, slow queries (the spike runs them on the HTTP threads), large bodies, and recovery from many workers dying at once. A fresh runtime does not undo a V8 exploit, which lasts until its process ends. That is spike D.

## D. OS sandbox: pass

2026-12-15. Ubuntu 24.04, kernel 6.8, arm64, in a Lima virtual machine (6 cores, 8 GB) on the same Mac. macOS tried as well.

Native code inside a worker could not start a program, open a file, open a socket or touch another process. Normal endpoints still work, at no measurable cost.

### Run it

On Linux, from `spikes/`:

```
cargo test --release --features spike-layout/probe                        # all but the memory test
cargo test --release --features spike-layout/probe -- --include-ignored   # needs a systemd user session
SPIKE_SANDBOX=full ./target/release/spike-limits soak 800                 # spike B under the sandbox
```

The `probe` feature adds native code that tries each forbidden action directly, as an attacker who has escaped V8 would. It is off in normal builds.

### Pass checks

| Check | No sandbox | Landlock only | seccomp only | Both |
|---|---|---|---|---|
| Start a program | works | blocked | blocked | blocked |
| Read `/etc/passwd` | works | blocked | blocked | blocked |
| Read the database file | works | blocked | blocked | blocked |
| Connect over TCP | works | blocked | blocked | blocked |
| All 29 probes | 25 work | 18 work | 0 work | 0 work |
| Normal endpoints | work | work | work | work |

The other probes cover processes, files, UDP and Unix sockets, signals, debugging, and kernel features with a history of exploits, such as io_uring and user namespaces. The 4 that fail without a sandbox are blocked by Ubuntu itself.

Spike B under the sandbox: all 50 attacks end the same way as without it. In a run of 800 attacks, 109,311 good requests succeeded and none failed.

### What it does

1. The server starts a worker in its own cgroup with a memory limit. It asks the kernel to kill the worker if the server dies.
2. The worker reads its snapshot, the last file it ever opens.
3. Still on one thread, it turns on Landlock with nothing allowed, then a seccomp filter that allows about 50 system calls and refuses the rest.
4. Only then do threads, V8 and app code start. If any step fails, the worker exits.

### Numbers

Median of three runs, 4 workers with 16 runtimes each, in the virtual machine:

| | No sandbox | Full |
|---|---|---|
| Constant, reused, req/s | 96,400 | 98,500 |
| Five reads, reused, req/s | 27,500 | 26,200 |
| Constant, fresh, req/s | 6,580 | 6,600 |
| Five reads, fresh, req/s | 4,780 | 4,740 |
| Worker start | 2.9 ms | 3.6 ms |

The differences are about as large as those between identical runs. Creating the cgroup brings a worker's start to about 10 ms.

With a 256 MB limit, a call that uses over 2 GB got its worker killed in 0.65 s, and the next request succeeded.

### macOS

`sandbox_init` works: the worker runs normally with everything denied, and a small script using the same profile could not read files, start programs, connect or signal its parent. It is on by default, so developers meet the same limits as in production. Apple has marked it deprecated, and there is no equivalent memory limit, so macOS stays a development platform.

### Surprises

1. **V8 silently falls back to a weak random source.** It opens `/dev/urandom` for every runtime and uses the clock if that fails. We now give V8 the system's random source directly, so no file access is needed.
2. **Tokio opens a socket pair on first use.** The worker triggers that before locking down, so the filter can refuse all new sockets.
3. **Landlock alone is not enough.** It does not cover UDP, starting processes by `fork`, signals on this kernel, or file permissions. seccomp covers them. Landlock is the second line if the filter has a mistake.

### What an escaped attacker can still do

- Read whatever is in that worker's memory, including other requests running in it.
- Send the server any message a worker may send. In this spike that includes **any SQL on the app's database**.
- Write to the server's error log, which the worker inherits.
- Attack the kernel through the system calls that remain.
- Stay until the worker exits. A fresh runtime does not remove them.

### What this changes

- **Phase 05:** the server treats every message from a worker as hostile. It, not the worker, decides which user and endpoint a request belongs to. Workers should also be replaced regularly.
- **Phase 06:** rules on database access must be enforced by the server, since checks made inside the worker do not count. Today the plan gives every endpoint full access to the app's database. Endpoints could instead declare the tables they read and write, and SQLite can enforce that per query.
- **Phase 11:** the memory limit needs a cgroup the server may manage. Ship a systemd unit with `Delegate=yes`.
- **Linux 5.13 or later is required.** Without Landlock the server should refuse to run app code.

### Not covered

- Running on x64. The filter compiles for it but has not been run, and the system calls differ slightly. CI must run these tests there.
- Older kernels and other distributions.
- Docker. The sandbox worked under Podman in spike E, but the memory limit has not been tried in a container.
- Whether the remaining system calls can be narrowed further.

## E. Executable: pass

2026-12-15. Same Mac and Ubuntu virtual machine (arm64). `libsui` 0.16.4.

One tool attaches an app to a prebuilt macOS or Linux runtime, from either system. The output is one file that starts in milliseconds whatever the app's size, and a sandboxed worker can still read the app from it.

### Run it

```
cargo test --release -p spike-executable
B=target/release
$B/spike-runtime snapshot /tmp/snapshot
$B/spike-attach $B/spike-runtime /tmp/snapshot engine/fixtures/orders.create.js <static folder> /tmp/app
/tmp/app serve 4000
```

### Pass checks

| Check | Result |
|---|---|
| Runs with no developer tools | Pass on Linux, in ten container images including one with no shell. On macOS it links only to system libraries, but has not been tried on a clean Mac |
| `codesign --verify --strict` | Pass, whether attached on macOS or Linux |
| Startup does not grow with app size | Pass, after the first launch on macOS |
| Base size recorded | Pass, below |

### Numbers

| | macOS | Linux |
|---|---|---|
| Runtime | 65 MB | 74 MB |
| Runtime, stripped | 48 MB | 53 MB |
| Stripped, gzip | 17 MB | 18 MB |
| Start, 1 MB app | 3 ms | 1 ms |
| Start, 200 MB app | 3.5 ms | 1 ms |
| First launch of a new file, 1 MB / 200 MB app | 0.6 s / 1.6 s | no difference |
| Memory after start, 200 MB app | 3 MB | 5 MB |
| Attach a 200 MB app | 0.3 s | not measured |

Attaching the 200 MB app used about 940 MB of memory, because `libsui` works on copies.

### How it works

- The app is an index followed by the files. The system loads pages from the executable only when they are touched.
- **Startup checks the hash of the index. Each file is checked on first use.** Hashing everything at startup would make it slower for bigger apps. A `verify` command checks all of them.
- Attaching the same app to the same runtime gives identical bytes, on macOS or Linux.

### Signing

- The macOS signature needs no Apple tools, so **a Linux CI machine can build the macOS version**.
- One changed byte makes macOS kill the program. If the signature is made valid again, our own hash reports the damaged file by name.
- Notarization requires the hardened runtime, under which V8 crashes unless the signature has the `allow-jit` entitlement. With it, everything works. `libsui` cannot add entitlements, so a notarized build needs a second signing step with a real signing tool.
- Gatekeeper rejects the ad-hoc signature, as expected. An app downloaded in a browser will be blocked until it is notarized.

### Linux versions

The runtime needs at least the glibc of the system it was built on, so build on an old one. Built on Rocky Linux 8 (**glibc 2.28**), it ran on Debian 11 to 13, Ubuntu 20.04 and 22.04, Rocky 8 and 9, Amazon Linux 2023 and a distroless image. Alpine does not use glibc and will not work.

Spike D's sandbox also worked in all of those containers, under Podman.

### Surprises

1. **The V8 snapshot belongs to one runtime build**, and two builds of it differ. Each prebuilt runtime has to ship with its own.
2. **Attaching twice gives a macOS program that passes `codesign` but does not start.** The tool refuses.
3. **Running `strip` on a finished Linux executable removes the app.** It then reports that no app is attached. Strip the runtime before attaching.
4. **macOS scans a new executable on its first launch**, and takes longer for bigger files. Deploys should allow for it.

### What this changes

- **Phase 03:** a runtime release is a stripped binary plus its snapshot, per platform. The CLI downloads that pair and checks it. App size is limited to 2 GB, since macOS file offsets are 32 bits and `libsui` does not check.
- **Phase 11:** build the Linux runtime on glibc 2.28. Notarizing is a separate signing step with `allow-jit`.

### Not covered

x64 on either system (`libsui` handles Intel Macs differently and calls Apple's `codesign`), Windows, a real Developer ID, notarization, and a clean Mac.

## F. Agent sign-in: works locally, not tried in Claude

2026-12-15. Same Mac. `rmcp` 3.15.0, `axum` 0.8. Everything ran on this machine, with no public address and no changes to Claude's settings.

All of [flow 1](../plan/01-app-flows.md#1-connect-an-agent) works with an agent built on `rmcp`'s client, which follows the same public rules as Claude's but is not Claude. The server accepts Claude's real client documents. How Claude itself behaves is still unknown.

### Run it

```
cargo test -p spike-agents                         # add -- --include-ignored to read Claude's documents online
cargo run --release -p spike-agents                # then open the address it prints in an agent
```

Sign in as `sam` or `alex` with the password `password`.

### Steps

| Step | Result |
|---|---|
| 1. Connect with read access, list orders | Pass |
| 2. Ask to place an order, approve, call again | Pass. The existing grant changes, no second one appears |
| 3. Decline | Pass. Read access still works, and the library stops asking after three tries |
| 4. Remove write access, then disconnect | Pass. Both apply to the next call |
| 5. Access token expires | Pass. Replaced unnoticed, three times in a row |
| 6. Grant less than was asked | Pass. The client carries on with what it got |
| 7. Client ID on a private network | Pass. Refused without connecting |
| The same in Claude Code and claude.ai | **Not tried** |

### Attacks tried

- 23 bad client IDs and return addresses, including look-alikes, a document claiming to be Claude, and private addresses. All stopped on our own page, with no redirect.
- Codes and refresh tokens used twice, by another agent, with the wrong secret, or in another app. A second use also ends the tokens from the first.
- Submitting someone else's consent screen, or adding permissions it did not offer.
- Getting past the permission check with batches, repeated JSON fields and escaped names. No order was placed.

### Choices

- **Use `rmcp`** for the protocol. It served tools from a table, as our endpoint registry will, and handled both the 2025-11-25 and 2026-07-28 versions. It has no OAuth server, so that part is ours: about 1,000 lines here, with the pages.
- **Permission checks run before `rmcp`.** Clients only start a sign-in on an HTTP 401 or 403, which a tool cannot send. The tool checks again.
- **Tokens carry no rights.** They point at a grant, which is why changes apply at once.
- **No MCP sessions.** Each call stands alone.
- **One grant per user and agent.** A request for more access does not say which connection it is for. So two computers running Claude Code share one grant, and disconnecting one disconnects both.
- **Sign in first, then look up the agent.** Otherwise strangers could make the server fetch addresses.

### Surprises

1. **Claude Code will always show "We can't verify who made this agent".** It runs on the user's computer, and any program there can claim to be it. The consent screen now shows the warning together with the domain it claims.
2. **Asking for a permission the user's role does not allow would loop**, because approving cannot help. Those calls now get an ordinary tool error that says so.
3. **Browsers apply a page's form rules to the redirect that follows.** The consent page has to list the agent's address in its security policy.

### What this changes

- **Flow 1:** the wording for agents on the user's own computer.
- **Phase 10:** decide how to treat a refresh token used twice by accident, such as after a lost reply. Today it signs the agent out. A short grace period is common.
- **Our agent harness** can use `rmcp`'s client. It has to reset the library's count of access requests after each success.

### Not covered

- Claude Code and claude.ai. Anthropic's docs disagree on whether Claude Code asks the user again and retries, or fails with a message.
- Whether a model explains a refusal well, or keeps trying. There was no model in these tests.
- The consent screen in a real browser. A simulated one sent the forms.
- Public HTTPS, storage that survives a restart, and rate limits.

## G. Bundler: pass

2026-12-15. A check for [phase 03](../plan/03-build-toolchain.md), not one of the six spikes. Rolldown 1.5.0, Lightning CSS 1.0.0-alpha.72, TypeScript 7.0.2.

Rolldown works in the same workspace as `deno_core`, and needs no Node. It also showed that npm packages make a fresh runtime five times slower to start, and a way to avoid that.

### Run it

```
cd spikes/bundler/sample && npm install --ignore-scripts && cd ../..
cargo test -p spike-bundler -p spike-engine
cargo run --release -p spike-bundler -- bundler/sample /tmp/out
```

### Checks

| Check | Result |
|---|---|
| Builds beside `deno_core` | Pass. No version conflicts |
| An endpoint using Zod and TypeScript runs in the engine | Pass, including validation and JSON Schema output |
| A React page with CSS modules renders | Pass, in headless Chrome |
| A package that needs `fs` fails with a clear message | Pass. Names the package and every file on the way to it |
| Errors lead back to a TypeScript line | Pass, through the source map |
| Same project, same output | Pass, also from another folder |
| Type checking without Node | Pass. TypeScript 7 is a native program: 24 MB, 9 MB compressed |

The tests also pass on Linux arm64, apart from the last check and the page, which were tried only on macOS.

### Numbers

| Measure | Result |
|---|---|
| Build the sample's endpoints | 10-28 ms |
| Build the sample's React client | 38 ms |
| Build 3,100 small files | 75 ms |
| Type check the sample | 0.42 s |
| The bundler program | 32 MB |

Rebuilding everything on each save is fast enough. No incremental builds are needed.

### Saving the loaded app

Spike A measured a fresh runtime at 0.73 ms, but with a tiny endpoint. Adding Zod raised it to 5 ms, because every request loaded the library again. [Decision 27](../plan/00-decisions.md) relies on fresh runtimes being cheap.

The fix is to load the app once, save it in a V8 snapshot, and start every request from that copy:

| Fresh runtime | macOS | Linux arm64 |
|---|---|---|
| Sample with Zod, loading each time | 4.99 ms | 5.58 ms |
| Sample with Zod, saved | 0.97 ms | 1.10 ms |
| Tiny endpoint, saved | 0.65 ms | |
| 3.4 MB bundle with 40,000 functions, saved | 8.2 ms | |

Making the copy takes about 30 ms for the sample. The cost now follows the size of the app, so a very large one is still slow to start.

App code now runs *before* V8 starts, so it can lay traps for it. Spike A's surface map is unchanged when started this way. New tests cover the traps, and spike B's attacks are still stopped (300 of 300, also inside the Linux sandbox).

### Surprises

1. **V8 puts removed globals back** at every start from a snapshot: `WebAssembly` and `SharedArrayBuffer`. An app that defined its own `WebAssembly` got the real one. We now delete everything that is not on the allowlist at each start, then restore the app's own globals.
2. **An ordinary app could crash V8 at every start.** V8 adds a few features late, such as `Iterator.concat` and `Error.stackTraceLimit`, and crashes if the app has set them. We set the app's versions aside and put them back. A test fails if a V8 upgrade changes the list.
3. **`deno_core` fixes the random seed while building a snapshot.** Every build would have had the same "random" values. We start V8 ourselves to avoid it.
4. **One process can use only one snapshot.** Two different ones crash V8. Our workers run a single app, so this fits.
5. **Rolldown no longer handles CSS**, and only warns about missing imports. Both are fixed in our plugin code.

### What this changes

- **Top-level code runs once per server start**, not once per request. Random values, times and other state computed there are shared by every request. Host functions, including environment values and secrets, should exist only inside handlers.
- **`Temporal` is missing in top-level code**, though handlers have it.
- **Apps may not freeze `Error`, `Iterator`, `Date.prototype` or the global object.** The build says so.
- **The server makes the copy at startup**, in a locked-down worker. The CLI cannot make it for another platform, and at 30 ms there is no need to store it.

### Not covered

- `@import` and `url()` in CSS, images, and code splitting.
- Frameworks with their own compilers, such as Vue and Svelte, and Tailwind. Their tools are JS programs that need Node.
- Making the copy inside the sandbox, large real-world dependencies, Windows, and Linux x64.
- Hundreds of different npm packages. Only Zod and React were tried.
