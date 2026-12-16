import { defineEndpoint, schema } from "script-server";
import { total } from "../lib/prices";

export default defineEndpoint({
  name: "orders.create",
  description: "Add up the price of an order.",
  path: "/api/orders",
  access: "public",
  input: schema.object({
    sku: schema.string().max(20).describe("Product code, such as A1"),
    quantity: schema.int().min(1).max(100),
  }),
  output: schema.object({ total: schema.int().describe("In cents") }),
  async handler({ input }) {
    const price = total(input.sku, input.quantity);
    if (price === undefined) throw new RangeError(`unknown sku ${input.sku}`);
    return { total: price };
  },
});
