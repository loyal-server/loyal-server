import { expect, test } from "script-server/test";

test("shows customers only their own orders", async ({ app }) => {
  const sam = app.as("customer", "sam");
  const alex = app.as("customer", "alex");
  await sam.call("orders.create", { sku: "A1", quantity: 1 });
  await alex.call("orders.create", { sku: "B2", quantity: 2 });
  expect((await sam.call("orders.list")).output).toMatchObject([{ sku: "A1", quantity: 1 }]);
  expect((await alex.call("orders.list")).output).toMatchObject([{ sku: "B2", quantity: 2 }]);
});

test("shows everything only to staff", async ({ app }) => {
  expect((await app.call("orders.all")).error).toMatchObject({ status: 401, code: "sign_in_required" });
  expect((await app.as("customer").call("orders.all")).error).toMatchObject({ status: 403, code: "not_allowed" });
  const { output } = await app.as("staff").call("orders.all");
  expect(output!.map((order) => order.user)).toContain("dev-customer");
});
