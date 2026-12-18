import { expect, test } from "script-server/test";

test("agents do what their user allowed, and ask for more", async ({ app }) => {
  const reader = app.agentFor("customer", { scopes: ["orders:read"], name: "robin" });
  const writer = app.agentFor("customer", { scopes: ["orders:read", "orders:write"], name: "robin" });
  const order = { sku: "A1", quantity: 1 };
  await expect(reader.call("orders.create", order)).toThrow("needs more access");
  expect((await writer.call("orders.create", order)).total).toBe(250);
  // The endpoint's own errors reach the agent with their messages.
  await expect(writer.call("orders.create", { sku: "ZZ", quantity: 1 })).toThrow("There is no product with this code");
  expect(await reader.call("orders.list")).toMatchObject([{ sku: "A1" }]);
});
