import { defineEndpoint, schema } from "script-server";
import { prices } from "../lib/prices";

export default defineEndpoint({
  name: "prices.list",
  description: "List products and their prices.",
  method: "GET",
  path: "/api/prices",
  access: "public",
  input: schema.object({
    most: schema.int().min(0).optional().describe("Leave out products above this price, in cents"),
  }),
  output: schema.record(schema.int().describe("In cents")),
  // Safe, because nothing outside the handler ever changes.
  reuse: true,
  mcp: { expose: true, scope: "orders:read", readOnly: true },
  handler({ input: { most = Infinity } }) {
    return Object.fromEntries(Object.entries(prices).filter(([, price]) => price <= most));
  },
});
