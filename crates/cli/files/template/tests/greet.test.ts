import { expect, test } from "script-server/test";

test("greets by name", async ({ app }) => {
  const { output } = await app.call("greet", { name: " Sam " });
  expect(output).toEqual({ text: "Hello, Sam!" });
});

test("greets a stranger", async ({ app }) => {
  const { output } = await app.call("greet");
  expect(output?.text).toContain("stranger");
});
