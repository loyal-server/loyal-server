# Risks and open questions

## Risks

### 1. The V8 dependency chain
[TrailBase](https://github.com/trailbaseio/trailbase) is the closest existing project: a single Rust executable with SQLite, auth, admin UI and JS/TS endpoints. It started on V8 and moved to WebAssembly (Wasmtime). Its [changelog](https://github.com/trailbaseio/trailbase/blob/main/CHANGELOG.md) says the Deno/V8 dependency chain was "one of the driving factors", and also that JS is slower on the new runtime.

We keep V8 because JS speed is a core goal and JS/TS is our only language. To contain the cost:
- All `deno_core` use stays in one crate behind a small interface.
- Versions are pinned and upgraded on a schedule. `deno_core` is still pre-1.0 (0.414.0 on 2026-12-07).
- Avoid other crates that share heavy dependencies with it.
- Spike A's surface map and attack tests run on every upgrade, since a new version can expose new functions.
- Starting apps from a snapshot depends on V8 details that upgrades can change, such as which features it adds late. Tests detect this (check G). If it stops working, we can go back to loading the app for each request, at several milliseconds each.
- `deno_core` also has a QuickJS backend. Spike A found it runs our endpoint but is not yet safe or stable enough to be a fallback.

### 2. V8 isolates are not a complete sandbox
A V8 bug could give app code control of its process. The process that runs app code therefore needs OS-level restrictions too. Proposed answer: a small supervisor process starts and restarts a worker, and the worker, which runs JS, cannot start processes. This also leaves room for nested servers later. Spike B showed that app code can also hang its process in ways only a kill can stop, so HTTP, auth and databases must live outside it (decision 25). Spike D showed that the OS can deny a worker all files, network and programs. What remains is the private connection to the server, so the server must treat every message from a worker as hostile (phases 05 and 06).

### 3. Attaching an app to a signed binary
On macOS, changing a binary invalidates its signature, so the build must embed correctly and then re-sign. [libsui](https://github.com/denoland/sui), from Deno's team, is built for this. Spike E showed that it works, even from Linux. Still open: notarization, which needs a separate signing step, and Intel Macs, which `libsui` handles differently.

### 4. Linux portability
TrailBase reported that Deno's prebuilt V8 needs glibc, which ruled out fully static musl builds. Confirmed in spike E: the runtime needs glibc, and built on Rocky Linux 8 it runs with 2.28 or later. Alpine is not supported.

### 5. v1 scope
Nesting and Tauri are out, but agent access adds an OAuth authorization server, which is security-critical and a large piece of work. If v1 needs more cuts, take passkeys first, then signing in with outside OAuth providers, then the admin MCP. Keep user-controlled agent access.

### 6. The differentiator could be copied
As of 2026-12-15:
- TrailBase ships a local MCP proxy and has open pull requests for a native, OAuth-protected MCP server ([#262](https://github.com/trailbaseio/trailbase/pull/262), [#276](https://github.com/trailbaseio/trailbase/pull/276)). As described, it gives administrators the admin API, not app users. An admin MCP alone will not set us apart.
- Supabase offers an [OAuth server for MCP](https://supabase.com/docs/guides/auth/oauth-server/mcp-authentication), but the developer builds the MCP server and the consent screen.

Our advantage is having endpoint schemas, users, permissions, consent and activity logs in one product. PocketBase and Convex have not been checked.

### 7. The name
`script-server` is taken on npm, and [bugy/script-server](https://github.com/bugy/script-server) is an established GitHub project (about 1,900 stars) that also provides a web UI for running scripts. Rename before anything is public.

### 8. Claude is untested
Agent access works with an independent client library, but nobody has connected Claude to it yet. Differences would show up in asking for more access, where Anthropic's own docs disagree. Try it before phase 10 is designed in detail, if registering a test server with Claude becomes acceptable.

### 9. Pre-release build tools
Lightning CSS is an alpha release, and Rolldown's Rust interface is made mainly for its own Node package. It changes often and removed CSS support. Pin exact versions and keep all use of both in one crate.

## Open questions

| Question | Answer by | Suggested default |
|---|---|---|
| Do the sandbox and memory limit work inside Docker? | 11 | The sandbox works in Podman; test Docker. The memory limit may have to come from the container |
| Should endpoints declare which tables they read and write? | 06 | Yes, enforced by the server. Otherwise any exploited endpoint reaches the whole app database |
| Can apps store uploaded files? | 06 | Yes, through a storage API confined to the data folder |
| Background and scheduled jobs in v1? | 04 | No, but leave room in the definition format |
| WebSockets or server-sent events in v1? | 05 | No WebSockets; allow streamed responses |
| Does the server handle TLS itself? | 05 | Run behind a reverse proxy in v1 |
| Which license? | 11 | MIT or Apache-2.0. TrailBase is OSL-3.0, so do not copy its code |
