# Threat model

What loyal-server protects, from whom, and how. It is for people who review
the code, operators who decide where to run an app, and developers who want to
know what the server does for them and what it leaves to them. Report problems
as [SECURITY.md](../SECURITY.md) says.

## What runs where

A developer writes a site and endpoints in JavaScript or TypeScript. The CLI,
`loyal-server`, bundles them, and attaches the bundle to a prebuilt runtime:
one executable, which the operator runs on Linux.

The running app has these parts:

- **The server process** answers HTTP, checks every input and output against
  the endpoint's schema, enforces access, runs SQL, makes outgoing requests, and
  serves the sign-in pages, the OAuth server for agents, and MCP.
- **Worker processes** run the app's JavaScript in V8. They are locked down
  before app code loads, and they ask the server for everything else.
- **The data folder** holds the app's SQLite database, the server's own
  databases (users, sessions, grants, admins, the audit trail, telemetry) and
  snapshots.
- **The admin listener** serves the dashboard and the read-only admin MCP on a
  port of its own, `127.0.0.1:3001` by default.

## Who is trusted

| Who | Trusted with | Not trusted with |
|---|---|---|
| The operator, and whoever runs commands on the machine | Everything: they own the data folder and the program | |
| The developer | Their own code | |
| npm packages in the app | Nothing beyond the endpoint that runs them | Files, the network, other endpoints' tables, secrets |
| Admins of the dashboard | What their role allows | Running commands on the machine |
| The app's users | Their own account, and endpoints that their role may call | Other users' data |
| Agents | What their user granted, for as long as the grant lasts | More than their user can do at that moment |
| Everyone else on the internet | Public endpoints and pages | |

The developer is trusted and their dependencies are not (decision 3). Hosting
code from strangers is out of scope: one app is one developer's code.

## What is protected

- The app's data, and each user's part of it.
- Accounts: passwords, sessions, passkeys, API tokens and agents' grants.
- Secrets in environment values, which only the app's code sees, during its
  calls. Every endpoint sees all of them, so they are not kept from one
  endpoint's packages.
- The machine the app runs on.
- The admin dashboard, and what admins can do there.
- The programs themselves, from the release to the operator's machine.

## Boundaries, threats and defenses

### 1. Workers and the server (focus area)

App code, and every npm package in it, runs in workers. Assume that a package
is malicious, or that an attacker exploits V8 and runs native code in a worker.

- **The operating system locks the worker down** before app code loads
  (decision 28). On Linux: Landlock removes all file and TCP access, and a
  seccomp filter allows only the system calls a worker needs. Either layer holds
  if the other has a mistake. A worker that cannot lock itself down never runs
  app code. On macOS, where apps run only for development, `sandbox_init` with a
  deny-all profile.
- **Workers have no secrets of the server's.** They get only the environment
  values that the app declares under `env`, and only during a call. Every
  endpoint of the app gets all of them.
- **The server checks every message from a worker.** Messages are framed and
  limited in size. Input is checked against the endpoint's schema before the
  worker sees it, and output after; undeclared fields are refused (decisions 35
  and 36), so a secret column cannot slip out.
- **SQL runs in the server**, with the tables the endpoint declares (decision
  44). SQLite's authorizer refuses everything else: other tables, the server's
  own, `ATTACH`, and changes to tables. `GET` endpoints cannot write.
- **Outgoing requests are made by the server**, only to hosts in the app's
  `fetch.allow` (decision 6). Every redirect is checked again, private and
  local addresses are refused unless declared, and sizes and times are limited.
- **Each request gets a fresh V8 runtime** unless the endpoint opts in to reuse
  (decision 27), so state cannot pass between users.
- **Limits**: time per call, V8's heap, and on Linux a memory limit per worker
  that the kernel enforces (`--worker-memory`). A worker that breaks a limit is
  killed and replaced.

Fuzzing: `worker_messages`, `sql`, `schemas`.

### 2. The OAuth server for agents (focus area)

Agents connect on behalf of the app's users through OAuth 2.1 with PKCE. Any
stranger can start the flow, name any client, and choose its addresses.

- **Signing in comes first.** The server fetches an agent's client document
  only for a signed-in user, so strangers cannot make it fetch addresses.
- **Client documents** are fetched with the same checks as endpoints' requests:
  plain `https` addresses only, no private networks, small and quick. Their ID
  must match the address. Agents that need a secret or a key are not supported.
- **Browsers are sent back only to addresses the document lists**, exactly.
  Programs on the user's own computer (loopback addresses) may use any port,
  and the consent screen says that nobody can tell who made them.
- **PKCE with S256 is required**, and so is the exact `resource`. `state` goes
  back to the agent as it came. Codes are single use and short lived.
- **Tokens point at a grant** that holds the scopes (decision 30). A change to
  the grant applies to the next call. Grants end after 90 days by default.
- **Refresh tokens rotate.** A second use ends all of the grant's tokens, except
  within 60 seconds of a lost reply (decision 62).
- **The consent screen and Connected agents are the server's own pages**
  (decision 68). Apps can restyle them, not weaken them.
- **Operators can turn agents off** for the app, a role or a tool, and end every
  connection.

Fuzzing: `oauth_forms`, `agent_documents`.

### 3. The admin listener (focus area)

- **Private by default**: it listens on `127.0.0.1`, and operators reach it
  through an SSH tunnel (decision 23). Exposing it takes `ADMIN_URL` with
  HTTPS.
- **Admins sign in only with passkeys** (decision 59). The first admin uses a
  one-time code that the server prints. Only the operator's commands make new
  codes.
- **Roles**: viewers see everything; admins also change users, settings and
  rows, and call endpoints; owners also write with SQL and manage admins.
  Changes in production ask for confirmation, and everything is in the audit
  trail.
- **The client is the server's own**, with a strict Content-Security-Policy, and
  never turns text from the app's data into HTML.
- **The admin MCP is read-only** (decision 17), uses tokens that owners make,
  and cannot query the app's data, whose text could instruct the operator's
  agent (decision 67).
- Admins are kept in `admin.db`, outside snapshots, so a restore cannot change
  who runs the server.

### 4. Users and sign-in

- Passwords are hashed with Argon2id; sign-in attempts are limited per address
  and per account.
- Sessions are random values whose hashes are stored. With HTTPS the cookie is
  `__Host-session`, `Secure`, `HttpOnly`, `SameSite=Lax`. Every sign-in makes a
  new session.
- A request that changes something with a session cookie must come from the
  app's own pages.
- An account exists only once its email address is proven, and accounts at
  other providers are never linked silently (decisions 51 and 55).
- API tokens always have scopes and an end date (decision 56).
- Pages after sign-in stay in the app: a `next` address that would leave it,
  as browsers read it, becomes `/`.

### 5. Browsers and the app's pages

- A strict Content-Security-Policy by default (decision 42); the app lists what
  else its pages may load.
- The server answers only at `PUBLIC_URL`'s host, and checks the origin of
  changes.
- Every endpoint has a rate limit per client (decision 43).

### 6. The data folder

- SQLite in WAL mode; a finished write survives a power cut (decision 47).
- A snapshot is made before every migration. The data folder is only upgraded
  forward.
- Grants and tokens are in `system.db`, so restoring a snapshot ends access
  that was given after it (decision 61).
- File permissions are the operator's: the printed systemd unit gives the
  folder mode 700 and the service a user of its own.

### 7. The programs and their supply chain

- Releases are built only by GitHub Actions from a tag, with checksums, an
  SBOM, build attestations and notes (decision 72). Actions are pinned by
  commit.
- The CLI checks every runtime it downloads against checksums built into it,
  and keeps nothing that fails.
- The macOS CLI and development runtime are signed with the hardened runtime
  and notarized; only the development runtime has an entitlement, `allow-jit`.
- npm install scripts are off (decision 22), and packages must be pure
  JavaScript (decision 7).
- A bundle's files are checked against their hashes when first used, so a
  damaged program says which file changed. This is not a defense against
  someone who can change the program: they can change the hashes too.
- The server reads an advisory file of the newest release once a day and warns
  of known problems in its own version; `UPDATE_CHECK=off` stops it.

Fuzzing: `bundle`, `executable`.

## What is not protected

- **A malicious developer or operator.** They control the code and the machine.
- **Denial of service by sheer volume.** Limits per client help; a large attack
  needs a proxy or a service in front.
- **TLS.** A reverse proxy handles HTTPS (decision 40), and must pass on the
  `Host` and the client's address.
- **The front end's own code.** npm packages in the client run in users'
  browsers. The Content-Security-Policy limits where they can send data, and
  they never see passwords, because sign-in pages are the server's own.
- **Logic in the app's endpoints**, such as an endpoint that returns another
  user's order because it did not check the owner. The server enforces roles,
  scopes, tables and schemas; which rows belong to whom is the app's.
- **macOS in production.** Its sandbox interface is deprecated and
  undocumented; it is good enough for a developer's machine.
- **Kernels older than 5.13**, which lack Landlock. Workers do not start there.

## How it is checked

- Unit and integration tests for each defense above, on Linux and macOS.
- On each server, the app's `check` starts a worker with the sandbox, which
  tries to read and write files, use the network and start a program, and
  fails unless each is refused.
- Fuzz targets in [`fuzz/`](../fuzz), each with a property that must hold, not
  only "it does not crash": nothing an endpoint may not read appears in its
  answers, browsers go back only to listed addresses, pages after sign-in stay
  in the app, and requests reach only allowed hosts. They are run by hand, not
  on a schedule or before each release.
- A review of the OAuth server, the sandbox and the worker boundary before
  version 1.0, by the maintainer, following
  [the review brief](../release/review.md). It is not an independent review.
  Its findings are fixed, or listed here with the reason.
