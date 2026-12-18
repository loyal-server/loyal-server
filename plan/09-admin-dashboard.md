# 09: Admin dashboard

> **Design approved 2026-12-18.**

**Goal:** a minimal, clean interface for running one server instance.

## Screens

- **Overview:** health, traffic, errors, version, environment name.
- **Endpoints:** every definition, its schema and access rule, with a generated form to call it.
- **Data:** browse and edit tables, run queries, see migration history, take and restore snapshots.
- **Users:** accounts, roles, permissions, sessions, tokens.
- **Agents:** connected agents, their grants, and switches to turn off access. Built in phase 10.
- **Settings:** app settings and feature gates.
- **Logs and metrics.**
- **Audit trail.**

## Approach

- Admin accounts are separate from app users. The first one is made with a one-time code that is printed at startup, with no default password. Signing in needs a passkey or a second factor. Both were moved here from phase 07.
- The dashboard is a static client built with our own toolchain, using an admin API implemented in Rust. This tests the product without giving app code a route to admin functions.
- Endpoint forms are generated from JSON Schema, with a raw JSON editor for shapes the form cannot express.
- Calls from the test form really run. Show the environment name prominently, and ask for confirmation before calling an endpoint that changes data in production.
- The query tool is read-only by default. Writing needs a separate permission and is audited.
- Values from app data are always treated as untrusted text, since a stored script running in the dashboard would have admin rights.

## Main choices

1. **The dashboard has its own listener, on `127.0.0.1:3001` by default**, set with `ADMIN_ADDRESS`. It is reached through an SSH tunnel, as decision 23 says. Exposing it takes `ADMIN_URL` with an HTTPS address, behind the proxy. Requests are refused unless they name `localhost`, `127.0.0.1` or the host of `ADMIN_URL`, so that a web page cannot reach it by changing what its own name points to. App code has no way to it.
2. **Admin accounts are in a file of their own, `admin.db`**, like the audit trail. Snapshots leave it out, and a restore does not change who can run the server. Admins are not users of the app, and have no role there.
3. **Admins sign in only with passkeys.** A passkey is something they have, unlocked with something they know or are, so it is the second factor without a password or code app. Through the tunnel, passkeys belong to `localhost`, which browsers allow without HTTPS. With `ADMIN_URL`, they belong to its host.
4. **New admins come from one-time codes.** At the start, while there is no admin, the server prints a code that is valid for an hour. Later, `my-app admin invite NAME` prints one, also for an admin who lost their passkeys. Whoever can run commands on the machine can do anything anyway. This replaces `my-app admin setup-code` in [01-app-flows.md](01-app-flows.md).
5. **Three admin roles.** `viewer` sees everything. `admin` also changes users and settings, edits rows and calls endpoints. `owner` also writes with SQL and manages admins. The first admin is an owner.
6. **The client is TypeScript without a framework**, built with our bundler and kept in the repository. A test fails if it is out of date. It never makes HTML from text, which a test also checks, and its pages forbid every script but its own.
7. **Every change is in the audit trail, with the admin as the actor.** Without the entry, nothing changes, as in phase 08. A call from the endpoint form runs as the chosen user, or as a visitor, and is recorded with way `admin`.
8. **Snapshots can be taken in the dashboard, but restored only with the command.** A restore needs the server stopped, so the dashboard explains the command and its snapshot's name. Upgrades and rollbacks stay commands too.
9. **`dev` opens the dashboard without signing in**, at `localhost:3001`, as an owner. This exists only in the development runtime.

## Details

### Listener and sessions

- The admin API is JSON under `/api/`. Every other path serves the client.
- A change needs the exact address of the dashboard in `Origin`, and JSON. A page of another app on `localhost`, even another port, cannot send one, although browsers give it the same cookies.
- The session cookie is `HttpOnly` and `SameSite=Strict`, and its name has the instance's ID, so dashboards of staging and production can be open side by side through two tunnels.
- Sessions end after 30 minutes without a request, or after 12 hours. `my-app admin sign-out NAME` ends them at once.
- Failed sign-ins are counted with the metrics, as for users, and slowed down per address.

### Admin accounts

```
$ my-app admin                         # Admins, roles, passkeys, last sign-in
$ my-app admin invite rob --role owner # A one-time code, valid 1 hour
$ my-app admin role rob viewer
$ my-app admin sign-out rob
$ my-app admin remove rob
```

- The code is entered on the dashboard's first page, which then asks for a name for the passkey and makes it.
- Each admin can have 10 passkeys. Owners add and remove admins in the dashboard too. The last owner cannot be removed or lowered.
- Passkeys of `localhost` from several servers all show in the browser's list, so each is named with the app and environment, such as `rob · my-app staging`.

### Environment name

`ENVIRONMENT_NAME` is shown at the top of every screen, in a color of its own for `production`. A server without the name is treated as production, and the dashboard says that the name is missing.

In production, every change asks for confirmation that names it, such as "Call orders.create as sam@a.example in production?". Calls of GET endpoints do not, since they cannot write.

### Screens

| Screen | Shows | Changes, from `admin` |
|---|---|---|
| Overview | Version, environment, time up, requests and errors of the last hour, dropped telemetry, size of the data folder, pending sign-up invitations | |
| Endpoints | Each endpoint, its access rule, input and output schemas | Calls, with a form or JSON, as a visitor or a chosen user |
| Data | Tables and their columns, rows in pages, migrations that ran, snapshots | Rows added, edited and deleted; snapshots taken. With `owner`: SQL that writes |
| Users | Accounts, roles, how they sign in, sessions and tokens | Invite, role, sign out, disable, enable, delete, as `my-app users` does |
| Settings | Each setting, its value and default, gates | Set and reset with a form; export to a file, import after showing what changes |
| Logs and metrics | `my-app logs` and `my-app stats`, with filters | |
| Audit trail | `my-app audit`, with filters | |
| Admins | Admins, roles and passkeys | With `owner`: invite, role, remove |

### Data

- Queries run on a connection that cannot write, for 5 seconds at most, and show up to 1,000 rows. An owner can choose to write, and the SQL is stored in the audit trail.
- Rows are edited by their primary key, in a transaction that checks the old values first. The audit entry names the table, the key and the columns, but not the values, as phase 08 stores facts and not content.
- Values are shown as text. Long ones are cut, with a way to see all of it.

### Endpoint form

- Built from the input schema: strings, numbers, booleans, choices, lists and objects. Anything else, or a wish for it, opens the JSON editor.
- The answer shows the status, the body, how long it took and the request's ID, which leads to its log lines.
- A call takes the user's rules, limits and role, as if they had made it. Admins cannot call as an agent; that comes with phase 10.

### Accessibility

Every screen works by keyboard, with visible focus and a link past the menu. A script drives headless Chrome through each screen and runs axe-core on it. It runs on a developer's machine, as the passkey checks of phase 07 did, and its result is part of each step's tests.

## Steps

Each ends with something that runs:

1. **Admins.** The listener, `admin.db`, the first code at the start, `my-app admin`, passkey sign-in, sessions, and the client's frame: menu, environment name, sign-out. The client is built and checked by a test. `dev` opens it signed in. *Built:* `admin.db` with admins, passkeys, sessions and codes. Codes are 8 letters of Crockford's base 32, such as `7KQ2-M9XD`, and forgive lowercase, missing dashes and O for 0. The server prints the first one while there is no admin, and only with `DATA_DIR`. `ADMIN_ADDRESS` sets the listener, or turns it `off`; a port that is taken stops the start. Pages at `127.0.0.1` go to `localhost`, since browsers have no passkeys at addresses; other names are refused. The cookie is `admin-PORT`, or `__Host-admin` with `ADMIN_URL`. Ten wrong codes or refused passkeys in a minute, from everyone together, make the rest of the minute wait. `my-app admin` lists, invites, changes roles, signs out and removes, all in the audit trail, which shows admins by name. A new code for an existing admin adds a passkey; the role stays. The client is built from `crates/runtime/admin` into `admin/built`, and `UPDATE_ADMIN=1` rebuilds it. `dev --admin-port` (3001) signs in as `developer`, an owner. Tried in headless Chrome with a virtual passkey device: the first admin, an invited one, signing out and in.
2. **Reading.** Overview, logs, metrics and the audit trail. *Built:* `/api/overview`, `/api/logs`, `/api/stats` and `/api/audit`, for every role, with the same JSON as `--json` of the commands, which now share that code. The overview has the version, environment, time up, size of the databases, the last hour's requests, errors, refusals, limits and dropped entries, users by state, and the number of admins. Filters are in the page's address, so that a view can be passed on: endpoint, errors only, time, and one request by its ID, which lowercase finds too. Newest first, 50 at most by default and 500 at most. Request IDs in the audit trail lead to their logs, and endpoints in the metrics to theirs. `dev` records telemetry too now, for its dashboard, once the app stores something; apps that store nothing still get no data folder. The client's types are checked with `tsc -p crates/runtime/admin/client`, by hand.
3. **Users and settings,** with changes, confirmation in production, export and import, and admins for owners. *Built:* `/api/users`, `/api/settings` and `/api/admins`, which owners alone reach. Admins and owners change things with POST: users are invited, given links, roles, sign-outs, disabled, enabled and deleted; settings are set, reset, exported and imported; owners make admin codes and change, sign out and remove admins. The same rules as the commands apply, through the same code. In production, which an environment without a name is, a change without `confirm: true` gets 428, and the page asks first. An import shows what would change and what is not accepted, and is applied only without problems. A new role now also changes a pending invitation. Every change is in the audit trail, failed ones too. Tried in headless Chrome against the orders example in production, with each question answered yes.
4. **Endpoints,** with forms from schemas, the JSON editor and calls as a user. *Built:* `/api/endpoints` lists each endpoint as the app declares it: address, who may call, scope, agents, tables, limits, schemas and errors. `/api/endpoints/call` runs one as a visitor or as a user, by email, after the same checks of role and input as their own call, with the same time, memory and at-once limits; only the limit per client does not apply. Disabled users cannot call. Each call has its own request ID, is in the logs with the way `admin` and the user, and is in the audit trail as `endpoint.call`, with the user's ID. In production, endpoints whose method is not GET need confirmation. The form covers strings, numbers, booleans, choices, lists and objects; other schemas open the JSON editor, and the two can switch while keeping what was typed. The answer shows status, body, time and the request, which leads to its log. Tried in headless Chrome against the orders example in production: an order as a user, a declared error, a public GET as a visitor, and a staff list.
5. **Data,** with tables, rows, edits, queries, migrations and snapshots. *Built:* the app database has two users for the dashboard after the endpoints': one reads every table, and one also writes them. Both go through the database's own threads and authorizer, so neither can change tables or use the server's own, and the database now opens whenever there is one, even if no endpoint uses it. `/api/data` shows tables, views and columns, the migrations that ran, with time and version, and snapshots with the command that restores each. `/api/data/rows` gives pages of 100 by key, or by `rowid`. Queries are for every role and read only; owners can let one write, which is in the audit trail with its SQL. One query at a time, for 5 seconds, showing 1,000 rows. Admins add, change and delete rows: a change names the row by its key and its values as shown, so a row that changed since gets 409. Keys are not changed, and views and tables without a way to name rows are not edited. The audit trail names the table, key and columns, never new values. Admins take snapshots. Values are text, long ones cut with a way to see all. Tried in headless Chrome against the orders example in production.
6. **Milestone 3.** Each screen checked by keyboard and with axe-core. The example app run from the deploy and rollback flows of phase 01, with only the dashboard and commands. *Built:* `crates/runtime/admin/check.mjs` starts an app built from `examples/orders` with a data folder of its own, signs in with Chrome's virtual passkey device, and checks 18 screens and states, such as an endpoint's answer and a row being changed, in light and dark. On each it runs axe-core 4.14.1 for WCAG 2.2 AA and best practice, and tabs through: the first stop is the link past the menu, every control is reached, and each shows its focus. Run it with `node crates/runtime/admin/check.mjs PROGRAM AXE`, where AXE is `axe.min.js` of axe-core. Its first run found warnings in log lines with too little contrast and a metrics column without a heading; both are fixed, and it finds nothing now. Comparing settings before an import no longer asks for confirmation in production, since it changes nothing.

   The milestone ran on macOS with the orders example, in staging and production folders side by side: `check`, the first start with its migrations and code, the first admin, settings changed and exported in staging, the same file promoted by sha256 and started in production, the import reviewed and applied, `check` of 0.2.0 while 0.1.0 served, naming the migration that the old version does not survive, the upgrade with its snapshot, a row added in the dashboard, the refusal of 0.1.0 naming `snapshot restore before-0.2.0`, the restore with its typed confirmation, and 0.1.0 running again with the data from before, the imported settings, the admins and the audit trail. No database file was opened by hand. Found and left for a decision: the flows name `my-app version`, but the program has `--version`, which shows app, runtime and content without the git commit; and `check` tests the mail server and says that the app would not start without it, while `serve` starts. Not tried: an SSH tunnel, `ADMIN_URL` behind a real proxy, browsers other than Chrome, and screen readers.

## Done when

- Every task in the phase 01 deploy and rollback flows that needs a person can be done here or from the CLI.
- It is usable by keyboard and passes an automated accessibility check.
- **Milestone 3:** the example app can be operated without opening a database file by hand.
