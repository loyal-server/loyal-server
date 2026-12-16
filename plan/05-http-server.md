# 05: HTTP server

**Goal:** serve static files and endpoints quickly from one hardened process tree.

## Scope

- Static files from the embedded bundle: content hashes, cache headers, precompression, range requests, SPA fallback.
- Routing to endpoints through the isolate pool.
- The process layout chosen in spike C, with the OS restrictions from spike D.
- Security defaults: body limits, timeouts, rate limits, CSRF protection, strict security headers.
- Health and readiness checks, and graceful shutdown.

## Approach

- Use an established Rust HTTP stack rather than writing one.
- Static requests never enter JS.
- Limit concurrent calls per endpoint, so that one that hangs cannot take every runtime.
- A worker process that overruns its time limit is killed and replaced by a spare.
- When the isolate pool is full, queue briefly and then return 503 rather than growing without limit.
- Admin routes live on a separate listener bound to localhost by default, so exposing the dashboard is a deliberate choice.
- Proxy headers are trusted only from configured addresses.

## Done when

- Benchmarks for static files and a simple endpoint are recorded and run in CI to catch regressions. Set targets from spike C.
- A crashed worker restarts without manual action.
- Overload, slow clients and oversized bodies are covered by tests.
- **Milestone 1:** the example app runs as a single executable.
