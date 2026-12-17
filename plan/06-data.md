# 06: Data

> **Design approved 2026-12-16.**

**Goal:** SQLite as the only database, with safe access from endpoints, migrations and backups.

## What was tried

With SQLite 3.55 on a Mac and in a Linux arm64 VM, 2026-12-16:

| Question | Result |
|---|---|
| Can SQLite limit a query to certain tables? | Yes, if the tables must be named exactly. About 45 attempts to get around it failed |
| Can views grant access to the tables behind them? | **No.** SQLite says which view a read comes through, but a query can fake that: `WITH a_view AS (SELECT * FROM secrets)` got the data |
| Can two databases be copied as of the same moment while the app writes? | Yes. Two files of 110 MB took 0.25 s, and writers waited 0.03 ms |
| What does it cost if every write survives a power cut? | At most 4,200 writes/s in the VM and 250/s on a Mac. With 50 writes sharing one commit: 355,000 and 11,000 |
| Can queries that never end be stopped? | Yes. One with a huge sort took up to 0.3 s longer than its limit |

## Main choices

1. **Every endpoint names the tables it uses**, and the server enforces it. Without that, one bad npm package or exploited endpoint reaches all data.
2. **One app database in v1**, not several. A transaction over several files is not safe against a power cut in SQLite's WAL mode, and each file would need its own migrations and rights.
3. **SQL, with no ORM.** Values can only be passed as parameters. TypeScript takes the developer's word for the type of a row, while the server still checks the endpoint's output.
4. **A transaction can do nothing but use the database**, for at most 1 second. Only one write can happen at a time, so waiting for `fetch` inside one would hold up everyone.
5. **A finished write survives a power cut.** Writes that arrive together share one commit, which makes this affordable.
6. **Migrations run when the server starts, after a snapshot.** There is also one snapshot a day, and 7 of those are kept.
7. **Feature gates are only on or off in this phase.** Gates by role or share of users need users, so they come with phase 07.
8. **No file uploads in v1.** Uploads need requests that are not JSON, streaming, and a way to serve the files safely. That is a phase of its own.

## Details

### Files

- `DATA_DIR` names the data folder. An app with migrations or settings does not start without it. `dev` uses `.data/` in the project.
- `app.db` holds the developer's tables and the list of applied migrations. `system.db` holds settings and gates, and later users and sessions. Phase 08 adds `telemetry.db`. App code can only reach `app.db`.
- Only the server's own user can read the folder. A lock keeps a second server out. Network drives are not supported, because SQLite needs reliable locks.

### Migrations

```sql
-- migrations/20261216103000_orders.sql
-- rollback: safe
CREATE TABLE orders (
  id INTEGER PRIMARY KEY,
  sku TEXT NOT NULL,
  quantity INTEGER NOT NULL
) STRICT;
```

- `script-server migration orders` creates a file with the current time in its name.
- All new migrations run in one transaction. If one fails, or leaves a broken foreign key, nothing has changed, and the server exits with the file and the problem.
- The database remembers a hash of each. One that was changed after it ran is an error.
- `check` runs all of them on an empty database, and warns about tables that are not `STRICT`, since those accept any type in any column.
- An older version starts only if every migration it does not know is marked `rollback: safe`. Otherwise it names the snapshot to restore.

### In endpoints

```ts
import { defineEndpoint, schema, sql } from "script-server";

export default defineEndpoint({
  name: "orders.create",
  path: "/api/orders",
  access: "public",
  db: { read: ["products"], write: ["orders"] },
  input: schema.object({ sku: schema.string().max(20), quantity: schema.int().min(1).max(100) }),
  output: schema.object({ id: schema.int() }),
  errors: { unknown_sku: { status: 404, message: "There is no product with this code" } },
  async handler({ input, db, error }) {
    const product = await db.first(sql`SELECT 1 FROM products WHERE sku = ${input.sku}`);
    if (!product) throw error("unknown_sku");
    const order = await db.first<{ id: number }>(
      sql`INSERT INTO orders (sku, quantity) VALUES (${input.sku}, ${input.quantity}) RETURNING id`,
    );
    return order!;
  },
});
```

| Call | Returns |
|---|---|
| `db.all(query)` | All rows |
| `db.first(query)` | The first row, or `null` |
| `db.run(query)` | How many rows changed |
| `db.batch([query, ...])` | The rows of each. One round trip, and all or nothing |
| `db.transaction(async (tx) => ...)` | What the function returns. An error undoes everything |

- `sql` turns every `${value}` into a parameter. Queries can be parts of others. `sql.name("sku")` is for names of columns, and `sql.text(text, values)` is for query builders.
- `write` includes reading. An endpoint also has to name tables that its writes change through triggers or foreign keys, and those behind a view. The error says which one is missing.
- An endpoint marked `readOnly` for agents, or with the method `GET`, cannot list anything under `write`. Other sites can make a browser send a `GET` with the user's cookie, so it must not change anything. This is only about the app's own tables: the server keeps sessions, limits and logs itself, for every request.
- Creating tables, `PRAGMA`, `ATTACH` and everything else that is not reading or writing rows is refused.
- Whole numbers beyond what JS can hold exactly are an error, not a rounded number. Binary data is a `Uint8Array`.

### Limits

- A query may take as long as its call has left, and return at most 8 MB. Memory for sorting is limited too.
- A transaction has 1 second from its first query, and `fetch` and `sleep` fail inside it. If the call ends or its worker dies, the transaction is undone.
- Reads run at the same time as writes, on one connection for each processor, up to 8.
- If the disk is full, writes fail and reads go on. The log says so.

### Development and tests

- `dev` applies a new migration when it is saved. An empty file is an error, so a new one is not applied before something is in it. If one that already ran has changed, it says so, and `script-server dev --reset` starts over.
- `seed.ts` fills new databases in `dev` and `test`. It can use all tables.
- Each test file gets a fresh database with migrations and seed data. Tests can use `db` too, with all tables.

### Snapshots

- Before migrations, once a day, and with `my-app snapshot create`, also while the server runs. Both databases are copied as of the same moment, and each copy is checked.
- The last 7 daily ones are kept, and those before the last 3 migrations. `SNAPSHOTS=off` is for operators with their own backups.
- `my-app snapshot restore <name>` works as in [flow 9](01-app-flows.md#9-upgrade-and-roll-back): the server must be stopped, and the current data is kept as another snapshot. Phase 07 ends all sessions and access of agents as part of this, before the data is put in place.
- Snapshots are on the same disk. The docs must say clearly that operators have to copy them elsewhere.

### Settings and feature gates

```ts
settings: {
  banner: schema.string().max(200).default(""),
},
features: {
  newCheckout: "Use the new checkout page",
},
```

- Handlers get `settings.banner` and `features.newCheckout`, with types. Values are in memory, so reading them is free, and a change applies to the next call.
- Every setting needs a default. A stored value that a new version no longer accepts is ignored, and the log says so.
- `my-app settings` lists and changes them, also while the server runs. The dashboard follows in phase 09.

## What remains risky

App code that has broken out of V8 can send any SQL it likes to the server. The rights above limit which data it reaches, but the query still runs inside the server process, so a memory bug in SQLite could be used against it. SQLite's own hardening for untrusted SQL is on, including its size limits. Databases in a process of their own would help more, and cost another round trip for each query. This can be added later without changing apps.

## Steps

Each ends with something that runs:

1. **Data folder and migrations**, in `serve`, `dev` and `check`. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - `my-app check` lists new migrations and says whether the running version will still work after them. It changes nothing, and works while that version serves.
   - `serve` takes its port before it migrates, so that a server nobody could reach changes nothing.
   - `check` does not yet compare with `main` in git, as [flow 5](01-app-flows.md#5-git) has it. The database itself refuses changed and late migrations.
2. **Queries in endpoints**, with rights for each table and limits. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - `all`, `first`, `run` and `batch` work.
   - `check`, `build` and the server's start fail if an endpoint names a table that no migration makes.
   - SQLite reports the names that a query gives to parts of itself as if they were tables. Such a name is allowed only if nothing in the database or in SQLite has it.
   - A failed query throws a `DatabaseError`, whose `code` says if it broke a rule of the table, such as `unique`.
   - The slow queries of one endpoint can take at most half of the reading connections.
3. **Transactions**, and writes that share a commit. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - Writes that wait at the same time share one commit, and are answered after it. If one fails, the others do not notice. One that takes longer than 50 ms gets a commit of its own.
   - Endpoints take turns, so one with many writes mostly holds up itself.
   - A transaction has a commit of its own, so it is much slower than `run` or `batch`. Use it only for writes that depend on what was read.
   - It needs a table in `db.write`. `batch` reads several things from one state without it.
   - `db` itself also fails inside a transaction, since it would not see the changes. A query that nobody awaited undoes the transaction.
   - A test kills the server during writes three times. Nothing that was answered is lost, and no transaction is there by half. A real power cut is not tested.
   - With 64 clients and `reuse`, per second:

     | | Mac | Linux VM |
     |---|---|---|
     | Read a row | 56,000 | 45,000 |
     | Write a row (before: 220 and 6,900) | 7,200 | 40,000 |
     | Transaction with a read and a write | 195 | 2,800 |
4. **Seed data and tests** with fresh databases. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - `seed.ts` has `export default defineSeed(async ({ db }) => { ... })` and runs after the migrations, for at most 30 seconds. It is never part of a finished app, so what every installation needs belongs in a migration.
   - A new database appears complete or not at all, so a seed that fails can be corrected and saved again.
   - Once a database has data, `dev` does not run `seed.ts` again. If the file changes, it says how to start over.
   - Migrations and seed data run once for `test`. Each test file then gets a copy. Tests in the same file share one.
   - `db` in seeds and tests is the same as in endpoints, with all tables. Tests and the app use the same database at the same time.
   - In tests, writes do not wait for the disk.
5. **Snapshots**, restoring them, and the rules for going back to an older version. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - Each is a folder in `DATA_DIR/snapshots/`, such as `before-1.5.0`, `daily-2026-12-16`, `manual-...` and `replaced-...`. It appears only when it is complete and checked. The last two kinds are never deleted automatically.
   - `my-app snapshot` has `create`, `list` and `restore <name>`. Restoring asks for the name of the app, or takes `--yes`.
   - A new `before-` snapshot replaces one for the same version, so a server that fails and restarts again and again does not push out the others.
   - An older version that cannot start looks for the newest snapshot that it works with, and names it.
   - Restoring refuses a damaged snapshot, and one that this version of the app does not work with. It also works if the current data is damaged.
   - Without space for a copy, no migration runs. Daily snapshots are then left out, and the log says so.
   - `dev` and `test` make none.
   - In the VM, a snapshot of 367 MB takes 0.34 s. Meanwhile writes were 16% slower, and the slowest took 124 ms.
   - Tried by hand with a full disk: writes fail, reads go on, and writes work again once there is space.
   - A test kills a restore at 16 moments. Each time, either the old data or the new is there.
6. **Settings and feature gates.** *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - `my-app settings` lists them with their defaults. `settings set <name> <value>` and `settings reset <name>` change them, and features are `on` or `off`. A running server uses the change within about half a second, for calls that start after that.
   - `script-server settings` does the same for the data of `dev`.
   - A setting and a feature cannot have the same name. One value can have at most 16 KB, since all of them go to the worker with each call.
   - A value of a setting that this version does not know is kept, in case an older or newer version is started again. `my-app check` lists those that it knows but would not use.
   - Tests change them with `app.set({ closed: true })`, until the end of that test.
   - Settings are not for secrets, and front ends get them only through endpoints.
   - `system.db` is made when something is first changed. An app that declares settings needs `DATA_DIR` even without migrations.
   - Snapshots and restores cover both databases. A restore that is interrupted after it has begun to put files in place is finished at the next start, so the two always belong together. The test that kills a restore checks this.
   - `dev --reset` also deletes settings.

## Done when

- The example app stores data and survives an upgrade that includes a migration.
- A failed migration and a restore are both covered by tests.
- Tests confirm app code cannot read the system database, or a table that its endpoint does not name.
- Killing the server during writes loses nothing that was answered, and leaves no half of a transaction.
- The speed of reads and writes is in the benchmark.
