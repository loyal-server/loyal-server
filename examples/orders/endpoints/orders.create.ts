import { defineEndpoint } from "script-server";
import { total } from "../lib/prices";

export default defineEndpoint({
  name: "orders.create",
  path: "/api/orders",
  access: "public",
  async handler({ input }: { input: { sku: string; quantity: number } }) {
    const price = total(input.sku, input.quantity);
    if (price === undefined) throw new RangeError(`unknown sku ${input.sku}`);
    return { total: price };
  },
});
