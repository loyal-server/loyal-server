import { defineEndpoint } from "script-server";

export default defineEndpoint({
  name: "greet",
  description: "Says hello.",
  path: "/api/greet",
  access: "public",
  handler({ input }: { input: { name?: string } | null }) {
    const name = input?.name?.trim() || "stranger";
    return { text: `Hello, ${name}!` };
  },
});
