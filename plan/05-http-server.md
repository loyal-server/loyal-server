# 05: HTTP server

**Goal:** serve static files and endpoints quickly from one hardened process tree.

## Scope

- Static files from the embedded bundle: content hashes, cache headers, precompression, range requests, SPA fallback.
- Routing to endpoints through the isolate pool.
- The process layout chosen in spike C, with the OS restrictions from spike D.
- Security defaults: body limits, timeouts, rate limits, CSRF protection, strict security headers.
- Health and readiness checks, and graceful shutdown.

## Already built

Phase 03 step 2 built the worker pool, loading at startup, replacing workers, the queue, static files with cache headers, body limits and graceful shutdown. Still missing: precompression, range requests, limits per endpoint, rate limits, limits on slow or idle connections, security headers beyond `nosniff`, and checks of the `Host` and `Origin` headers.

## Approach

- Use an established Rust HTTP stack rather than writing one.
- Static requests never enter JS.
- Limit concurrent calls per endpoint, so that one that hangs cannot take every runtime.
- At startup, a locked-down worker with a time limit loads the app and saves it as a V8 snapshot. The server checks its size and gives it to the other workers. If the app fails to load, the server does not start.
- A worker process that overruns its time limit is killed and replaced by a spare.
- The server treats every message from a worker as hostile. It keeps track of which user and endpoint each request belongs to, and never takes the worker's word for it.
- Workers are replaced regularly, since a fresh runtime does not remove an attacker who has escaped V8.
- When the isolate pool is full, queue briefly and then return 503 rather than growing without limit.
- Admin routes live on a separate listener bound to localhost by default, so exposing the dashboard is a deliberate choice.
- Proxy headers are trusted only from configured addresses.

## Done when

- Benchmarks for static files and a simple endpoint are recorded and run in CI to catch regressions. Set targets from spike C.
- A crashed worker restarts without manual action.
- Spike D's probes run in CI on Linux x64 and arm64, and all are blocked.
- Overload, slow clients and oversized bodies are covered by tests.
- **Milestone 1:** the example app runs as a single executable.
