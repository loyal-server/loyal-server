import { expect, test } from "script-server/test";

test("adds up the price", async ({ app }) => {
  const { output } = await app.call("orders.create", { sku: "A1", quantity: 3 });
  expect(output).toEqual({ total: 750 });
});

test("refuses unknown products", async ({ app }) => {
  const { error } = await app.call("orders.create", { sku: "nope", quantity: 1 });
  expect(error).toMatchObject({ status: 500, code: "internal" });
  expect(error?.detail).toContain("unknown sku nope");
});

test("refuses quantity 0 and unknown fields", async ({ app }) => {
  const { error } = await app.call("orders.create", { sku: "A1", quantity: 0, price: 1 });
  expect(error).toMatchObject({ status: 400, code: "invalid_input" });
  expect(error?.problems).toEqual([
    { path: "quantity", message: "must be at least 1" },
    { path: "price", message: "is not a known field" },
  ]);
});
