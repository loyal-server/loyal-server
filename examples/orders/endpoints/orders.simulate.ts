import { defineEndpoint, schema } from "script-server";
import { prices, total } from "../lib/prices";

export default defineEndpoint({
  name: "orders.simulate",
  description: "Estimate the average price of an order by making up many of them.",
  path: "/api/orders/simulate",
  access: "public",
  input: schema.object({ orders: schema.int().min(1) }),
  output: schema.object({ average: schema.number().describe("In cents") }),
  // Someone can ask for more than we are willing to compute.
  limits: { seconds: 0.5, atOnce: 2 },
  handler({ input }) {
    const skus = Object.keys(prices);
    let sum = 0;
    for (let i = 0; i < input.orders; i++) {
      const sku = skus[Math.floor(Math.random() * skus.length)]!;
      sum += total(sku, 1 + Math.floor(Math.random() * 10))!;
    }
    return { average: sum / input.orders };
  },
});
