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
