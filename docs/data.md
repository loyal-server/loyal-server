# Data

Each app has one SQLite database, in the folder that `DATA_DIR` names. Its
tables come from migrations, and endpoints use them with SQL.

## Migrations

```sh
loyal-server migration add_orders
```

That adds `migrations/20261216103000_add_orders.sql`, named with the time.
Write SQL into it:

```sql
CREATE TABLE orders (
  id INTEGER PRIMARY KEY,
  user_id TEXT,
  sku TEXT NOT NULL,
  quantity INTEGER NOT NULL
) STRICT;
```

- Migrations run in the order of their names, once on every database: in
  `dev` as soon as you save, and in a finished app when it starts. All new
  ones run in one transaction. If one fails, nothing changes, and the server
  says which and why.
- A migration that ran must not change. To change something, add another.
- `check` runs all of them on an empty database. It warns about tables that
  are not `STRICT`, which accept any type in any column.
- A migration after which the version before still works says so in a line
  of its own: `-- rollback: safe`. Adding a table or a column usually is.
  See [Operating](operating.md#going-back).

To remove a column safely, use two versions: stop using it in the first,
and drop it in the second.

`seed.ts` in the project fills new databases of `dev` and `test`, after the
migrations. A finished app never runs it.

```ts
import { defineSeed, sql } from "loyal-server";

export default defineSeed(async ({ db }) => {
  await db.run(sql`INSERT INTO products (sku, price) VALUES ('A1', 250)`);
});
```

`loyal-server dev --reset` starts with a new database.

## Queries

An endpoint names the tables that it uses, and can use no others:

```ts
db: { read: ["products"], write: ["orders"] },
```

`write` includes reading. A write that changes other tables, through a
trigger or a foreign key, needs those too, as do the tables behind a view.
The error says which one is missing. Endpoints with the method `GET`, or that
agents can use with `readOnly`, can only read.

```ts
const rows = await db.all<{ id: number; total: number }>(
  sql`SELECT id, total FROM orders WHERE user_id = ${user.id} ORDER BY id DESC`,
);
```

| | Returns |
|---|---|
| `db.all(query)` | All rows, at most 8 MB |
| `db.first(query)` | The first row, or `null` |
| `db.run(query)` | How many rows it changed |
| `db.batch([query, ...])` | The rows of each. All of them, or none if one fails |
| `db.transaction(async (tx) => ...)` | What the function returns. If it throws, nothing it did is kept |

- `sql` sends every `${value}` apart from the query, so values cannot change
  what it does. A query can be part of another. `sql.name("sku")` is for the
  name of a column or table, and `sql.text(text, values)` for query builders.
  Never put anything from a user into `text`.
- Types of rows are your word: TypeScript does not check them. The server
  checks the endpoint's output.
- Values are text, numbers, `null` and `Uint8Array`. `true` and `false`
  become 1 and 0. A whole number too large for JavaScript to hold exactly is
  an error, not a rounded number.
- A query that breaks a rule of its table throws a `DatabaseError`, whose
  `code` is `"unique"`, `"foreign_key"`, `"not_null"`, `"check"` or `"other"`.
- Only reading and writing rows is allowed. Creating tables, `PRAGMA`,
  `ATTACH` and the like are for migrations.

A finished write survives a power cut. Writes that arrive together share one
commit, which keeps that fast.

### Transactions

Use one for writes that depend on what was read:

```ts
await db.transaction(async (tx) => {
  const product = await tx.first<{ stock: number }>(sql`SELECT stock FROM products WHERE sku = ${sku}`);
  if (!product || product.stock < quantity) throw error("sold_out");
  await tx.run(sql`UPDATE products SET stock = stock - ${quantity} WHERE sku = ${sku}`);
});
```

No other endpoint writes meanwhile, so a transaction has at most 1 second,
and can do nothing but use the database: `fetch` and `sleep` fail in it.

## Users in your tables

Store `user.id`, which never changes and is never given to anyone else. Users
live in a database of the server's own, so a foreign key to them is not
possible. Deleting a user does not delete their rows in your tables: the
server does not know which ones are theirs.

## The data folder

| | |
|---|---|
| `app.db` | Your tables, and which migrations ran |
| `system.db` | Users, sessions, tokens, agents, settings, features and the theme |
| `admin.db` | The dashboard's admins and their passkeys |
| `alerts.db` | The dashboard's [alert rules](operating.md#alerts), and what fired |
| `telemetry.db` | Requests and log lines, for `logs`, `stats` and the dashboard |
| `audit.db` | Who changed what |
| `metrics.db` | The app's [metrics](endpoints.md#metrics), as sums for each hour |
| `snapshots/` | Copies of all of them |

Only the server's user can read it, and a lock keeps a second server out.
Network drives are not supported, since SQLite needs locks that work. `dev`
uses `.data/` in the project.

## Snapshots

A snapshot is a copy of all databases together, so users and their data stay
in step. They are made:

- before a new version changes data that is there, named after it, such as
  `before-0.2.0`. The last 3 are kept.
- once a day, such as `daily-2026-12-19`. The last 7 are kept.
- with `my-app snapshot create`, such as `manual-20261219-143000`. These are
  kept until you delete them.

`my-app snapshot list` shows them, and `my-app snapshot restore NAME`, with
the app stopped, replaces all data with one. It says what will be lost and
asks first, and keeps the data it replaces as another snapshot. A restore
signs everyone out and ends all API tokens and agents, since access that was
taken away after the snapshot would otherwise come back.

Snapshots are in the data folder, so they do not help if the disk fails. Copy
them elsewhere too: a snapshot's folder is complete, while the databases of a
running app may be in the middle of a write. Operators with backups of their
own can set `SNAPSHOTS=off`.
