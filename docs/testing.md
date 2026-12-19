# Testing

Tests are in files named like `tests/orders.test.ts`, and `loyal-server test`
runs them all. They call endpoints by name, through the same checks as real
calls: access, schemas, scopes and limits. Each file has a fresh database,
after the migrations and `seed.ts`, which the tests in it share.

```ts
import { expect, test } from "loyal-server/test";

test("customers place orders", async ({ app }) => {
  const { output, error } = await app.as("customer").call("orders.create", { sku: "A1", quantity: 2 });
  expect(error).toBe(undefined);
  expect(output).toMatchObject({ total: 500 });
});

test("visitors cannot", async ({ app }) => {
  const { error } = await app.call("orders.create", { sku: "A1", quantity: 2 });
  expect(error?.code).toBe("sign_in_required");
});
```

A call returns `{ output }`, or `{ error }` with the `code`, `message` and
`status` that a caller would get, and why a handler failed in `detail`.

## Callers

| | |
|---|---|
| `app.call(name, input)` | A visitor who is not signed in |
| `app.as("staff").call(...)` | A user with this role, whose ID is `dev-staff` |
| `app.as("customer", "sam").call(...)` | Another user with that role, `dev-sam` |
| `app.withToken("customer", ["orders:read"]).call(...)` | With an API token that has these scopes |
| `app.agentFor("customer", { scopes: ["orders:read"] }).call(...)` | As an agent does. Returns the output, and throws what the agent would see |

To call with input that is wrong on purpose, put `// @ts-expect-error` above
it.

## Settings, features and other servers

```ts
test("closed shops take no orders", async ({ app }) => {
  await app.set({ closed: true, mostPerOrder: 5 });
  const { error } = await app.as("customer").call("orders.create", { sku: "A1", quantity: 1 });
  expect(error?.code).toBe("closed");
});
```

`app.set` lasts until the end of the test. A feature can also be on for a
role, such as `"staff"`, or for a share, such as `"20%"`.

Tests never reach other servers. Every `fetch` of the app fails, unless the
test answers it:

```ts
app.onFetch((request) => {
  if (request.url === "https://rates.example/eur") return { json: { rate: 1.08 } };
});
```

## The database

`db` has every table, to prepare data or look at what an endpoint did:

```ts
test("orders are kept", async ({ app, db }) => {
  await app.as("customer").call("orders.create", { sku: "A1", quantity: 2 });
  const row = await db.first(sql`SELECT quantity FROM orders WHERE user_id = 'dev-customer'`);
  expect(row).toEqual({ quantity: 2 });
});
```

Import `sql` from `loyal-server` for that.

## Matchers

`expect(value)` has `toBe`, `toEqual`, `toMatchObject`, `toContain` and
`toThrow`, which needs `await`, and `.not` for each. The
[reference](reference/module.md#loyal-servertest) has them all.
