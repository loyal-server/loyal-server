import { defineEndpoint } from "script-server";
import { z } from "zod";
import { Product, priceOf } from "../lib/prices.ts";

const Input = z.object({ sku: z.enum(Product), quantity: z.int().min(1) });

export default defineEndpoint({
  name: "orders.create",
  schema: z.toJSONSchema(Input),
  async handler({ input, log }) {
    const order: z.infer<typeof Input> = Input.parse(input);
    log(`ordered ${order.quantity}`);
    return { total: priceOf(order.sku) * order.quantity };
  },
});
