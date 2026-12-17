import { expect, test } from "script-server/test";

test("tokens do what their scopes allow, and nothing else", async ({ app }) => {
  const reader = app.withToken("customer", ["orders:read"], "robin");
  const writer = app.withToken("customer", ["orders:read", "orders:write"], "robin");
  const order = { sku: "A1", quantity: 1 };
  expect((await reader.call("orders.create", order)).error).toMatchObject({ status: 403, code: "missing_scope" });
  expect((await writer.call("orders.create", order)).output!.total).toBe(250);
  expect((await reader.call("orders.list")).output).toMatchObject([{ sku: "A1" }]);
  // This endpoint has no scope.
  expect((await app.withToken("staff", ["orders:read"]).call("orders.all")).error?.code).toBe("not_allowed");
});
