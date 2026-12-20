# What is not supported

What loyal-server does not do, or not yet, so that you can tell early whether
it fits your app.

## Systems

- For now, releases are for macOS only: there are no Linux downloads, and a
  released CLI cannot build for Linux. Building loyal-server from source on
  Linux still works, but is not tested on every change. Linux releases will
  come back.
- Apps run in production on Linux, x64 or arm64, with glibc 2.28 or newer
  and a kernel from 5.13 on with Landlock turned on. Without it, the app's
  workers do not start, and the server says why. Distributions with musl, such as Alpine, are not
  supported.
- macOS on Apple silicon is for development. A program built there runs, but
  its sandbox uses an interface that Apple has deprecated and never
  documented, so it is not meant for others to use.
- Not Windows, and not Macs with Intel processors.
- `--worker-memory` needs Linux and systemd's `Delegate=yes`. In Docker, limit
  the container instead.
- Only Docker 29 was tried. Older versions may refuse system calls that the
  sandbox needs.

## App code

- Only the JavaScript language, `Intl`, and what handlers get: no Node APIs,
  no `require`, and none of the browser's, such as `URL`, `TextEncoder`,
  `setTimeout`, `atob` or a global `fetch`. npm packages that need them do not
  work. `check` names those that import Node's modules.
- `eval` and WebAssembly are not available.
- Endpoints have fixed paths, such as `/api/orders`, with no parameters in
  them, such as `/api/orders/:id`. Put those in the input.
- Input and output are JSON. There are no file uploads, form posts, streaming
  answers, server-sent events or WebSockets.
- No background jobs, timers or scheduled tasks: code runs only for a request,
  for at most 60 seconds.
- No server-side rendering. Pages are static files that call endpoints.
- `fetch` reaches only hosts that `app.config.ts` lists. Certificates are
  checked against the list built into the program, so a company's own
  certificate authority is not supported.
- No CORS: pages of other sites cannot read the app's answers.
- Environment values are for the whole app. Every endpoint gets all that
  `env` declares, so a secret cannot be kept from some endpoints' packages.

## Data

- One SQLite database for each app, on the server's own disk. Not a network
  drive, and no other databases.
- One server for each app. Apps do not run on several machines at once.
- No ORM: queries are SQL.

## Users and agents

- The sign-in pages are the server's. An app can change how they look with
  `auth.css`, but cannot replace them.
- Each user has one role.
- Accounts of other providers are never linked by their address alone.
- Agents must identify themselves with a client ID document at an `https`
  address. Agents that can only register anew with each server cannot connect.
- Agents cannot ask the user before each action. Scopes, read-only tools and
  disconnecting are what control them.
- The admin MCP only reads.

## Operating

- Each environment, such as staging or production, is a separate deployment.
  The dashboard shows one, and nothing moves between them by itself.
- The dashboard has no write access for agents, and its JSON API is not
  stable.
- Snapshots are on the same disk as the data. Copy them elsewhere yourself.

## Security

The app's own code is trusted, and its npm packages may not be: the sandbox
limits what a bad package or an exploited endpoint can reach. Hosting code
from strangers, with one server for several of them, is not supported. The
[threat model](threat-model.md) has the details.
