import { sql } from "script-server";
import { expect, test } from "script-server/test";

test("stores an order and its price", async ({ app, db }) => {
  const { output } = await app.call("orders.create", { sku: "A1", quantity: 3 });
  expect(output).toMatchObject({ total: 750 });
  const order = await db.first(sql`SELECT sku, quantity, total FROM orders WHERE id = ${output!.id}`);
  expect(order).toEqual({ sku: "A1", quantity: 3, total: 750 });
});

test("refuses unknown products", async ({ app }) => {
  const { error } = await app.call("orders.create", { sku: "nope", quantity: 1 });
  expect(error).toMatchObject({ status: 404, code: "unknown_sku" });
});

test("refuses quantity 0 and unknown fields", async ({ app }) => {
  // @ts-expect-error
  const { error } = await app.call("orders.create", { sku: "A1", quantity: 0, price: 1 });
  expect(error).toMatchObject({ status: 400, code: "invalid_input" });
  expect(error?.problems).toEqual([
    { path: "quantity", message: "must be at least 1" },
    { path: "price", message: "is not a known field" },
  ]);
});
