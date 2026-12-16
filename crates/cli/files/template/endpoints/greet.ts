import { defineEndpoint, schema } from "script-server";

export default defineEndpoint({
  name: "greet",
  description: "Says hello.",
  path: "/api/greet",
  access: "public",
  input: schema.object({
    name: schema.string().max(100).default("").describe("Who to greet"),
  }),
  output: schema.object({ text: schema.string() }),
  handler({ input }) {
    const name = input.name.trim() || "stranger";
    return { text: `Hello, ${name}!` };
  },
});
