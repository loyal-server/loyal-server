# Endpoints

An endpoint is a function that the server runs for one address, such as
`POST /api/orders`. Each file in `endpoints/`, also in folders below it, has
one as its default export. Other code can be anywhere in the project, and
endpoints import it.

```ts
// endpoints/orders.create.ts
import { defineEndpoint, schema, sql } from "loyal-server";

export default defineEndpoint({
  name: "orders.create",
  description: "Place an order.",
  path: "/api/orders",
  access: "user",
  db: { read: ["products"], write: ["orders"] },
  input: schema.object({
    sku: schema.string().max(20).describe("Product code, such as A1"),
    quantity: schema.int().min(1).max(100),
  }),
  output: schema.object({ id: schema.int(), total: schema.int().describe("In cents") }),
  errors: {
    unknown_sku: { status: 404, message: "There is no product with this code" },
  },
  async handler({ input: { sku, quantity }, user, db, error }) {
    const order = await db.first<{ id: number; total: number }>(
      sql`INSERT INTO orders (user_id, sku, quantity, total)
          SELECT ${user.id}, sku, ${quantity}, price * ${quantity} FROM products WHERE sku = ${sku}
          RETURNING id, total`,
    );
    if (!order) throw error("unknown_sku");
    return order;
  },
});
```

The [example app](../examples/orders) has more, and the
[reference](reference/module.md#endpoint) has every field.

## Who may call it

`access` is required:

| | |
|---|---|
| `"public"` | Everyone. `user` is `null` for visitors who are not signed in |
| `"user"` | Everyone who is signed in |
| `["staff"]` | Users with one of these roles, from `roles` in `app.config.ts` |

The server checks it before your code runs. Visitors get 401
`sign_in_required`, and users with another role 403 `not_allowed`. `via` says
how the call came: `"browser"` from the app's own pages, `"token"` with an API
token, or `"agent"`. API tokens and agents reach only endpoints with a
`scope`. See [Users](users.md) and [Agents](agents.md).

## Input and output

`schema` describes JSON. Input that does not match is refused before your
code runs, with what is wrong:

```json
{"error":{"code":"invalid_input","message":"The input does not match what this endpoint accepts","problems":[{"path":"quantity","message":"must be at most 100"}],"requestId":"1MA7DZN1VVTAM"}}
```

Fields that the schema does not list are refused too, in both directions. An
output that does not match fails the call, so that a column such as a password
hash cannot slip out of a row. An endpoint without `output` returns nothing.

| | |
|---|---|
| `schema.string()` | `.min()`, `.max()` in characters, `.pattern()`, `.email()`, `.url()`, `.date()`, `.dateTime()` |
| `schema.number()`, `schema.int()` | `.min()`, `.max()` |
| `schema.boolean()` | |
| `schema.oneOf("a", "b")` | One of these values |
| `schema.array(items)` | `.min()`, `.max()` in items |
| `schema.object({ ... })` | These fields, and no others |
| `schema.record(values)` | An object with any field names |

Every schema has `.optional()`, `.default(value)`, `.nullable()` and
`.describe(text)`. Descriptions are for people and agents that use the
endpoint. Patterns cannot look ahead or back.

The method is `POST` if `method` does not say otherwise. `GET` and `DELETE`
take their input from the address, as in `/api/prices?most=500`, so their
input can have no nested objects. A `GET` endpoint can only read the database:
other sites can make a browser send one, with the user's cookie.

## Errors

`errors` lists what can go wrong in normal use, each with a status from 400 to
499 and a fixed message. `throw error("unknown_sku")` sends it. Anything else
that throws is a 500 `internal` for the caller, and the details go to the
log, and to the caller only in `dev`.

Every answer that fails has a `requestId`. `my-app logs --request ID` shows that
request with every line it logged.

## What a handler can use

| | |
|---|---|
| `input` | The checked input, with defaults filled in |
| `user`, `via` | Who made the call, and how |
| `db` | The database, for the tables under `db`. See [Data](data.md) |
| `error(code)` | One of the endpoint's errors |
| `fetch(url, options)` | Requests to hosts that `fetch.allow` in `app.config.ts` lists. Nothing else |
| `env` | Values from the environment, which `env` in `app.config.ts` declares |
| `settings`, `features` | What the operator set, as it was when the call began |
| `crypto` | Random bytes and UUIDs, SHA-2 and HMAC |
| `log(...)` | A line in the log. `console.log` works too |
| `sleep(ms)` | Waits, which counts towards the time limit |

App code has the JavaScript language and `Intl`, and nothing of Node or of
browsers: no `URL`, `TextEncoder`, `setTimeout` or global `fetch`. Packages
from npm work if they need nothing more. `check` names those that import
Node's modules.

## Limits

```ts
limits: { seconds: 0.5, memoryMB: 128, bodyKB: 64, atOnce: 2, perMinute: 60 },
```

| | Usually | At most |
|---|---|---|
| `seconds` | 5 | 60 |
| `memoryMB` | 64 | 512 |
| `bodyKB` | 1024 | 8192 |
| `atOnce` | half of what the server can run | |
| `perMinute`, for each client | 300 | |

A call over the time or memory limit is stopped, with `time_limit` or
`memory_limit`. Past `perMinute`, clients get 429 with `Retry-After`. Each
call runs in a fresh copy of the app, so nothing is left over from the call
before, which could be another user's. `reuse: true` skips that for an
endpoint that keeps nothing outside its handler, which saves about a
millisecond.

## Values for the operator

```ts
// app.config.ts
env: {
  PAYMENTS_KEY: { secret: true },
  SUPPORT_EMAIL: { public: true },
},
settings: {
  banner: schema.string().max(200).default(""),
},
features: {
  newCheckout: "The checkout with one page",
},
```

- `env` values come from the environment of the server, and the app does not
  start without them. `dev` and `test` also read them from `.env` in the
  project. Secret ones are kept out of the log. Public ones reach the page too,
  as `env` from `loyal-server/client`.
- `settings` can be changed while the app runs, in the dashboard or with
  `my-app settings set banner "Closed on Monday"`. Each needs a default.
- `features` are off until the operator turns them on: for everyone, for a
  role, or for a share of users such as `20%`.

## Metrics

The app can count what matters to it, such as orders and money spent. It
declares each in `app.config.ts`:

```ts
metrics: {
  conversion: { description: "Orders made" },
  purchase: { description: "Items ordered", by: ["sku"] },
  total_spend: { description: "Spent", unit: "money" },
  sign_in_clicked: { description: "Went to sign in", from: "page" },
},
```

A handler records them with `track`, with a value of 1 unless it gives another:

```ts
async handler({ input, db, track }) {
  const order = await placeOrder(db, input);
  track("conversion");
  track("purchase", input.quantity, { sku: input.sku });
  track("total_spend", order.total);
  return order;
}
```

They count only when the call succeeds. A value is a whole number: money in its
smallest unit, such as cents. A label tells a metric apart, such as by product.
It must not say who somebody is: one with an `@` is stored as `other`, and so is
what goes beyond 500 different labels of a metric in a day.

A page records what has `from: "page"`, with `track("sign_in_clicked")` of
`loyal-server/client`, without a value or labels. Anyone can send these, so use
them for steps of a funnel and never for money or orders.

Stored are sums for each hour, for 2 years, in `metrics.db`. No single event and
no user is kept. Calls made from the dashboard do not count. In tests,
`app.call` returns what a call recorded as `tracked`.

## The page

Files in `client/` are the front end, described in [Pages](client.md). `index.html` and what it links are
built with their TypeScript and CSS. `client/public/` is copied as it is. A
front end with its own build, such as Vite, Vue or Svelte, is named in
`app.config.ts`:

```ts
client: { command: "npm run build", output: "client/dist" },
```

The page calls endpoints by their names, with types:

```ts
import { call, CallError } from "loyal-server/client";

try {
  const order = await call("orders.create", { sku: "A1", quantity: 2 });
} catch (error) {
  if (error instanceof CallError && error.code === "unknown_sku") {
    // ...
  }
}
```

Pages may load scripts, styles and the like only from the app itself, and
cannot be shown inside other sites. Scripts inside HTML do not run. To use
another site, list it under `browser` in `app.config.ts`, such as
`browser: { scripts: ["https://cdn.example.com"] }`.

The server protects endpoints, not files: anyone can load the front end, so it
must not contain secrets.
