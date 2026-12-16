# 06: Data

**Goal:** SQLite as the only database, with safe access from endpoints, migrations and backups.

## Databases

| Database | Holds | App code access |
|---|---|---|
| App (one or more) | The developer's tables | Full, through `db` |
| System | Users, roles, sessions, tokens, settings, feature gates | Only through specific APIs |
| Telemetry | Logs, metrics | None |

Separate files mean app code cannot query password hashes or sessions, and heavy logging does not hold up app writes.

## Scope

- A `db` API with bound parameters, transactions and query time limits.
- WAL mode, one queued writer and several readers per database.
- Ordered SQL migrations applied at startup. A failure aborts startup and leaves the database unchanged.
- Snapshots on demand, on a schedule and before migrations, plus a tested restore command. A restore ends all sessions, API tokens and agent grants.
- Typed app settings and feature gates, readable from endpoints and editable in the dashboard.

## Approach

- Offer batched queries. Each query from app code crosses to another process, and spike C found that this is most of the cost.
- Enforce database rules in the server, never in the worker. An exploited worker can send any SQL it likes.
- Block SQL that reaches other files, such as `ATTACH` and extension loading. Otherwise it would bypass the sandbox.
- A transaction that waits on `fetch` would block every other writer. Suggest transactions that cannot await anything except database calls, with a time limit.
- Feature gates start simple: on/off, by role, by percentage of users.
- SQL first, no built-in ORM. Pure-JS query builders should work on top.

## Done when

- The example app stores data and survives an upgrade that includes a migration.
- A failed migration and a restore are both covered by tests.
- Tests confirm app code cannot read the system database.
