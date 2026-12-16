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
