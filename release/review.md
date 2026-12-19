# Security review brief

This is the brief for the review of loyal-server before version 1.0, which the
maintainer does. It is not an independent review. It says what to look at, how to build and run it, and what is out of scope. What the
server must protect, and from whom, is in the
[threat model](../docs/threat-model.md): read it first. Its sections 1–3 are
the focus areas below.

## What loyal-server is

A developer writes a site and endpoints in JavaScript or TypeScript. The
`loyal-server` CLI compiles them into one Linux executable, which holds the
endpoints, a V8 runtime for them, SQLite, users and sign-in, an admin dashboard,
and an MCP server with OAuth for agents. Endpoints run in worker processes,
each locked down before it runs any of the app's code.

## What to review

In order of weight. Lines are approximate.

### 1. The sandbox and the worker boundary

The app's code, and every npm package in it, is untrusted. It must not get out
of its worker: no files, no network except allowed hosts through the server, no
programs, no tables its endpoint did not declare, no secrets it was not given.

| Code | What it does |
|---|---|
| [`crates/sandbox/src/lib.rs`](../crates/sandbox/src/lib.rs) (140) | The lockdown's interface |
| [`crates/sandbox/src/linux.rs`](../crates/sandbox/src/linux.rs) (210) | Landlock and seccomp; requires a single thread |
| [`crates/sandbox/src/cgroup.rs`](../crates/sandbox/src/cgroup.rs) (80) | Memory and CPU limits per worker |
| [`crates/sandbox/src/macos.rs`](../crates/sandbox/src/macos.rs) (30) | `sandbox_init`, for developers' machines only |
| [`crates/runtime/src/worker.rs`](../crates/runtime/src/worker.rs) (290) | A worker's start: what happens before and after lockdown |
| [`crates/runtime/src/wire.rs`](../crates/runtime/src/wire.rs) (170) | Messages between the server and workers |
| [`crates/runtime/src/pool.rs`](../crates/runtime/src/pool.rs) (710) | The server's side: starting, feeding and killing workers |
| [`crates/runtime/src/fetch/`](../crates/runtime/src/fetch) | Outgoing requests on a worker's behalf, and the allowed hosts |
| [`crates/engine/src/buffers.rs`](../crates/engine/src/buffers.rs) | The only `unsafe` outside the sandbox crate |

Worth a close look:

- Whether a worker can do anything before lockdown that it keeps after it: open
  descriptors, threads, mappings, state V8 set up.
- `engine::ask_the_kernel_first` in
  [`crates/engine/src/lib.rs`](../crates/engine/src/lib.rs). On x64 Linux, V8
  calls `uname` the first time it makes a platform, to decide whether to use
  memory protection keys, and aborts if seccomp refuses it. The worker makes
  and drops one platform before lockdown, so the answer is kept. Check that
  nothing else in V8 asks the kernel late, and that what it keeps is safe.
- Whether a worker that lies on the wire (any bytes, any message) can make the
  server read a table, call a host or reveal a secret it should not.

### 2. The OAuth server for agents

Agents (MCP clients) register, get a user's consent and receive tokens scoped to
what the user granted.

| Code | What it does |
|---|---|
| [`crates/runtime/src/auth/agents.rs`](../crates/runtime/src/auth/agents.rs) (710) | Authorization, consent, codes, tokens, refresh, revoking |
| [`crates/runtime/src/auth/agents/clients.rs`](../crates/runtime/src/auth/agents/clients.rs) (310) | Dynamic client registration and redirect addresses |
| [`crates/runtime/src/auth/agents/connected.rs`](../crates/runtime/src/auth/agents/connected.rs) (240) | Users' view of their connected agents |

Worth a close look: redirect matching, PKCE, code reuse, refresh rotation,
scopes on refresh, consent that can be forged or framed, and tokens of a removed
user or a revoked grant.

### 3. The admin listener

A second port, for operators: the dashboard, and the admin MCP.

| Code | What it does |
|---|---|
| [`crates/runtime/src/admin.rs`](../crates/runtime/src/admin.rs) (560) | The listener and its routes |
| [`crates/runtime/src/admin/`](../crates/runtime/src/admin) | Sign-in, reading, changing data, calling endpoints |
| [`crates/runtime/src/admins.rs`](../crates/runtime/src/admins.rs) | Admins and their roles |
| [`crates/runtime/src/mcp.rs`](../crates/runtime/src/mcp.rs) | The MCP server, for users' agents and the admin's |

Worth a close look: whether each role can do only what it allows, cross-site
requests into the dashboard, and whether the app's own listener can reach any
of it.

## How to build and run it

Building needs Rust (the version in `rust-toolchain.toml`) on Linux or macOS.
Linux with kernel 5.13 or later is where the sandbox is the one in production.

    make ci          # formatting, lints, and every test
    make fuzz        # every fuzz target, 60 seconds each
    make fuzz TARGET=oauth_forms SECONDS_PER_TARGET=600
    make fuzz-list

Fuzzing needs `cargo install cargo-fuzz`; `fuzz/rust-toolchain.toml` pins the
nightly it needs. Most targets check a property, not only that nothing crashes:

| Target | Property |
|---|---|
| `worker_messages` | Whatever a worker sends, the server reads it safely, and requests go only to allowed hosts |
| `oauth_forms` | Pages after sign-in stay in the app |
| `agent_documents` | Codes go back only to an agent's listed addresses, over HTTPS unless local |
| `sql` | An endpoint's queries never show or change a table it did not declare |
| `schemas` | What passes a schema is JSON |
| `bundle` | A damaged bundle reads back as packed, or is refused |
| `executable` | Finding the app in any file does not crash |

To try a built app, follow the [quick start](../docs/quick-start.md) and then
[deploying](../docs/deploying.md). On the server, `my-app check` tests the
sandbox: a worker tries to read and write files, use the network and start a
program, and the check fails unless each is refused.

## Out of scope

- A malicious developer or operator: they control the code and the machine.
- Bugs in an app's own endpoints, such as one that does not check who owns a
  row.
- Denial of service by sheer volume.
- TLS, which a reverse proxy handles.
- macOS in production: its sandbox is for developers' machines.
- Kernels older than 5.13, where workers do not start.

## Findings

Each finding is fixed before 1.0, or listed in the threat model with the reason
it is not. Anyone else who reviews the code should send what they find
privately, as [SECURITY.md](../SECURITY.md) says.
