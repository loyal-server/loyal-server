import { expect, test } from "script-server/test";

test("lists everything, or only what is cheap enough", async ({ app }) => {
  expect((await app.call("prices.list")).output).toEqual({ A1: 250, B2: 1200, C3: 4000 });
  expect((await app.call("prices.list", { most: 500 })).output).toEqual({ A1: 250 });
});

test("refuses a price that is not a number", async ({ app }) => {
  // @ts-expect-error
  const { error } = await app.call("prices.list", { most: "cheap" });
  expect(error?.problems).toEqual([{ path: "most", message: "must be a whole number" }]);
});
