import { defineEndpoint, schema, sql } from "script-server";

export default defineEndpoint({
  name: "orders.simulate",
  description: "Estimate the average price of an order by making up many of them.",
  path: "/api/orders/simulate",
  access: "public",
  db: { read: ["products"] },
  input: schema.object({ orders: schema.int().min(1) }),
  output: schema.object({ average: schema.number().describe("In cents") }),
  // Someone can ask for more than we are willing to compute.
  limits: { seconds: 0.5, atOnce: 2 },
  async handler({ input, db }) {
    const products = await db.all<{ price: number }>(sql`SELECT price FROM products`);
    let sum = 0;
    for (let i = 0; i < input.orders; i++) {
      const { price } = products[Math.floor(Math.random() * products.length)]!;
      sum += price * (1 + Math.floor(Math.random() * 10));
    }
    return { average: sum / input.orders };
  },
});
