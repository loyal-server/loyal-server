import { sql } from "script-server";
import { expect, test } from "script-server/test";

test("stores an order and its price", async ({ app, db }) => {
  const { output } = await app.as("customer").call("orders.create", { sku: "A1", quantity: 3 });
  expect(output).toMatchObject({ total: 750 });
  const order = await db.first(sql`SELECT user_id, sku, quantity, total FROM orders WHERE id = ${output!.id}`);
  expect(order).toEqual({ user_id: "dev-customer", sku: "A1", quantity: 3, total: 750 });
});

test("refuses visitors", async ({ app }) => {
  const { error } = await app.call("orders.create", { sku: "A1", quantity: 1 });
  expect(error).toMatchObject({ status: 401, code: "sign_in_required" });
});

test("refuses unknown products", async ({ app }) => {
  const { error } = await app.as("customer").call("orders.create", { sku: "nope", quantity: 1 });
  expect(error).toMatchObject({ status: 404, code: "unknown_sku" });
});

test("follows settings and features", async ({ app }) => {
  await app.set({ mostPerOrder: 2 });
  expect((await app.as("customer").call("orders.create", { sku: "A1", quantity: 3 })).error?.code).toBe("above_limit");
  expect((await app.as("customer").call("orders.create", { sku: "A1", quantity: 2 })).output).toMatchObject({ total: 500 });
  await app.set({ closed: true });
  expect((await app.as("customer").call("orders.create", { sku: "A1", quantity: 1 })).error?.code).toBe("closed");
});

test("refuses quantity 0 and unknown fields", async ({ app }) => {
  // @ts-expect-error
  const { error } = await app.as("customer").call("orders.create", { sku: "A1", quantity: 0, price: 1 });
  expect(error).toMatchObject({ status: 400, code: "invalid_input" });
  expect(error?.problems).toEqual([
    { path: "quantity", message: "must be at least 1" },
    { path: "price", message: "is not a known field" },
  ]);
});
