# 01: App flows

**Status:** agreed on 2026-12-15. Its assumptions are decisions 19-24 in [00-decisions.md](00-decisions.md). Spike F in [phase 02](02-runtime-spikes.md#f-agent-sign-in) tests flow 1 against Claude and may correct its details.

**Goal:** agree how people use this product, step by step, before building it. The output is this document and a sample project, not code.

The examples use an ordering app called `my-app`. There are two programs:
- `script-server` is the developer's CLI (codename).
- `my-app` is the finished executable that the CLI builds. It runs on the server with nothing else installed.

| Flow | Person |
|---|---|
| [1. Connect an agent](#1-connect-an-agent) | App user |
| [2. Expose an endpoint to agents](#2-expose-an-endpoint-to-agents) | Developer |
| [3. Create and develop](#3-create-and-develop) | Developer |
| [4. Test](#4-test) | Developer |
| [5. Git](#5-git) | Developer |
| [6. Release](#6-release) | Developer |
| [7. Deploy](#7-deploy) | Operator |
| [8. Promote](#8-promote) | Operator |
| [9. Upgrade and roll back](#9-upgrade-and-roll-back) | Operator |

## 1. Connect an agent

Sam uses my-app and wants their AI agent to look up orders.

### Connect

1. In my-app, Sam opens **Account > Connected agents** and copies the address shown: `https://my-app.example/mcp`.
2. Sam adds that address to their agent. The agent opens my-app in Sam's browser.
3. Sam signs in as usual, if not signed in already.
4. Sam sees the consent screen:

```
  Connect "Example Agent" to my-app?
  From: agent.example

  It will be able to:
    [x] See your orders and their status

  It is also asking to:
    [ ] Place and cancel orders for you
        It could do this without asking you each time.

  Access ends after: [ 90 days v ]

  You can change or end this at any time in Connected agents.

  [ Cancel ]   [ Connect ]
```

5. Sam selects **Connect**, returns to the agent and asks about an order.

Rules for this screen:
- Permissions that change something always start unticked.
- "From" shows the domain that published the agent's details. An agent running on the user's own computer, such as Claude Code, cannot prove who it is. Those show "We can't verify who made this agent" with the domain it claims to be from.
- The permission text comes from the developer's scope descriptions. Apps can restyle the screen but cannot hide the agent's origin, the permissions or the warning.

### Allow more later

1. Sam asks the agent to place an order.
2. The agent can see that the tool exists, but the server refuses the call and says which scope is missing.
3. The agent sends Sam back to the consent screen, which shows current access and the new request, unticked.
4. Sam allows it, and the agent tries again.

Added access always goes through the consent screen. If an agent does not support asking for more, Sam disconnects it and connects again.

### Review and disconnect

**Connected agents** shows each agent's permissions, when it connected, when it was last used, when access ends, and recent activity:

```
  Example Agent                      agent.example
  Can: see your orders, place and cancel orders
  Last used 5 minutes ago. Access ends 15 March.

  Today 14:02   Placed an order       Done
  Today 14:01   Looked up orders      Done
  Today 13:58   Placed an order       Blocked: not allowed

  [ Remove permissions ]   [ Disconnect ]
```

Removing a permission or disconnecting applies to the agent's next call. A call already running may finish.

### When something goes wrong

| Situation | What happens |
|---|---|
| Sam selects Cancel | The agent is told access was declined. Nothing is saved. |
| Access expires | The next call is refused and the agent asks Sam to connect again. |
| Sam's role changes | The agent loses whatever Sam loses, on the next call. |
| Sam's account is disabled | All of Sam's agents stop. |
| Sam changes their password | Sam is asked whether to disconnect all agents too. |
| The operator turns off agent access | Tools disappear and calls are refused. Grants are kept, and the Connected agents page explains why. |

## 2. Expose an endpoint to agents

1. Declare the permission once in `app.config.ts`, worded for users:

```ts
scopes: {
  "orders:read":  { access: "read",  description: "See your orders and their status" },
  "orders:write": { access: "write", description: "Place and cancel orders for you" },
},
```

2. Opt the endpoint in:

```ts
mcp: { expose: true, scope: "orders:read", readOnly: true },
```

3. Run `script-server dev`. The terminal lists what agents can see:

```
  Agent tools   http://localhost:3000/mcp
    orders.list     orders:read    read
    orders.create   orders:write   write
```

4. Connect an agent to the local address and go through the same consent screen users will see. The agent must run on the same computer, as Claude Code does. claude.ai can only reach a public HTTPS address, such as staging.

Startup fails if an exposed endpoint has no scope or description, or if an endpoint that writes uses a read scope.

`readOnly` is enforced, not just a label: those endpoints get a database connection that cannot write. The server cannot tell whether an outside `fetch` changes something, so `check` warns when a read-only endpoint uses it.

## 3. Create and develop

```
$ script-server new my-app
$ cd my-app
$ script-server dev

  App      http://localhost:3000
  Admin    http://localhost:3001
  Sign in  user@dev.test or admin@dev.test (no password in dev)
```

The template has one page, one endpoint, one migration and one test.

```
my-app/
  app.config.ts      app settings, described below
  package.json       npm packages, if any
  client/            front-end source
  endpoints/         one module per endpoint
  migrations/        SQL files, named by timestamp
  seed.ts            sample data for dev and tests
  tests/
  .env               local values and secrets, git-ignored
  .data/             local databases, git-ignored
  dist/              builds, git-ignored
```

While `dev` runs:
- Saving a client or endpoint file updates the browser. Errors show in the browser and terminal, with TypeScript line numbers.
- A new migration is applied on save. Editing one that has already been applied asks to reset the local database from `seed.ts`.
- Outgoing email prints to the terminal.
- Limits and blocked features match production.

Passwordless dev sign-in exists only in the development runtime that the CLI starts. It is not compiled into the runtime that ships.

### app.config.ts

```ts
export default defineApp({
  name: "my-app",
  version: "1.4.0",
  fetch: { allow: ["api.payments.example"] },
  env: {
    PAYMENTS_KEY:  { secret: true },
    SUPPORT_EMAIL: { public: true },
  },
  roles: ["customer", "staff"],
  scopes: { /* see flow 2 */ },
});
```

Three kinds of settings, kept apart:

| Kind | Set by | Changes | Example |
|---|---|---|---|
| App config | Developer, in code | With a new release | Allowed fetch hosts |
| Environment values | Operator, at startup | With a restart | Payment key, public address |
| App settings | Admin, in the dashboard | Immediately | Banner text, feature gates |

Public values are served to the front end when the page loads, so one build works in every environment. A value cannot be both secret and public.

Some paths belong to the server: `/mcp`, `/auth`, `/.well-known` and `/_app`. An endpoint that uses one fails at startup.

## 4. Test

```
$ script-server test
  orders.create
    ok  places an order for the signed-in user
    ok  rejects quantity 0
    ok  refuses an agent without orders:write
  3 passed
```

```ts
test("refuses an agent without orders:write", async ({ app }) => {
  const agent = app.agentFor("customer", { scopes: ["orders:read"] });
  const result = await agent.call("orders.create", { sku: "A1", quantity: 1 });
  expect(result.error.code).toBe("missing_scope");
});
```

- Tests run in the real runtime, with real limits and access rules.
- Each test file gets a fresh database with migrations and seed data applied.
- Tests can act as a visitor, a user with a role, or a user's agent.
- Outgoing `fetch` is blocked unless the test supplies a response.

`script-server check` covers types, config, schemas, scopes, migrations and unsupported packages without running the app.

## 5. Git

**Commit** source, migrations, tests, config and the lockfile. **Ignore** `.env`, `.data/` and `dist/`. `new` creates the ignore file and an `.env.example` listing the declared names.

1. Work on a branch and open a pull request.
2. CI runs `check`, `test` and `build`. `new` can add a CI file for this.
3. Merge to `main`, then tag a release.

Migrations are never edited after they reach `main`; add a new one instead. `check` fails if a migration already on `main` was changed, or if a new one sorts before it, which happens when two branches add migrations at once.

## 6. Release

```
$ script-server build --release --target linux-x64
  dist/my-app-1.4.0-linux-x64
  sha256  9f2c...
  runtime 1.2.0
```

- `--release` requires a clean git tree and a tag matching the version.
- The executable holds the server, front end, endpoints and migrations. It holds no secrets, and the build fails if a value from `.env` appears in the bundle.
- `my-app version` prints the app version, runtime version, git commit and content hash.

## 7. Deploy

First deployment, to staging:

1. Copy the executable to the server.
2. Set the environment values:

```
PUBLIC_URL=https://staging.my-app.example
ENVIRONMENT_NAME=staging
DATA_DIR=/var/lib/my-app
PAYMENTS_KEY=...
SUPPORT_EMAIL=...
```

3. Check, then start:

```
$ my-app check
  ok  environment values
  ok  data folder is writable
  ok  3 migrations to apply

$ my-app serve
  Migrations   3 applied
  App          127.0.0.1:3000
  Admin        127.0.0.1:3001 (this machine only)
  First admin  open the admin address and enter code 7KQ2-M9XD (valid 1 hour)
```

4. Point an HTTPS reverse proxy at port 3000. Agent connections and passkeys need the real HTTPS address, which is why `PUBLIC_URL` is required.
5. Open the dashboard through an SSH tunnel and create the first admin. `my-app admin setup-code` prints a new code if the first one expires, but only while no admin exists.

Startup order: check values, check migrations, snapshot, migrate, register endpoints, accept traffic. Any failure stops startup with a non-zero exit code and one message saying what to fix.

The docs include a service file so that the operating system restarts `my-app` after a reboot.

## 8. Promote

1. Test the release on staging.
2. Copy **the same file** to production and compare its sha256 with the build output. Do not rebuild.
3. Start it with production values.

Nothing else moves between environments. Users, data, admin accounts, app settings and connected agents belong to one environment. To carry settings or feature gates across, export them from one dashboard and import them in the other after reviewing the differences.

The dashboard always shows the environment name, so staging is hard to mistake for production.

## 9. Upgrade and roll back

### Upgrade

1. Run `my-app-1.5.0 check` while 1.4.0 is still serving. It lists pending migrations and whether rollback will be safe.
2. Stop 1.4.0 and start 1.5.0. It takes a snapshot, migrates, then accepts traffic.

The app is unavailable between the stop and the end of migration. A large migration makes this longer, so try it on a copy of production data first.

### If the migration fails

The change is undone, 1.5.0 exits, and 1.4.0 can be started again with its data intact.

### Roll back after a successful upgrade

Each migration states whether the previous release still works after it:

```sql
-- rollback: safe
ALTER TABLE orders ADD COLUMN note TEXT;
```

| Migrations since the old version | Rolling back |
|---|---|
| None, or all marked `safe` | Stop 1.5.0 and start 1.4.0. No data is lost. |
| Any not marked `safe` | 1.4.0 refuses to start and names the snapshot to restore. |

Restoring loses everything written since the snapshot, so the command says so and asks for confirmation:

```
$ my-app-1.4.0 snapshot restore before-1.5.0
  This replaces all data with the snapshot before-1.5.0 from 2026-12-16 14:30 UTC.
  Anything saved since then (2 hours 10 minutes) will be lost.
  The current data will be kept as another snapshot.
  Type the name of the app, my-app, to continue:
```

- A snapshot covers the app and system databases together, so users and their data stay in step.
- A restore signs everyone out and disconnects all agents and API tokens. Otherwise, access revoked after the snapshot would come back.
- To remove a column safely, use two releases: stop using it in the first, drop it in the second.

## Done when

- The sample project exists with the layout and config shown here.
- Someone unfamiliar with the project has read flow 1 and can say what the agent will be able to do.
