import { expect, test } from "script-server/test";

test("estimates the average order", async ({ app }) => {
  const { output } = await app.call("orders.simulate", { orders: 1000 });
  expect(output!.average > 7000 && output!.average < 13000).toBe(true);
});

test("gives up on too much work", async ({ app }) => {
  const { error } = await app.call("orders.simulate", { orders: 1e12 });
  expect(error).toMatchObject({ status: 504, code: "time_limit" });
});
