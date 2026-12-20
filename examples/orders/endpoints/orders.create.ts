import { defineEndpoint, schema, sql } from "loyal-server";

export default defineEndpoint({
  name: "orders.create",
  description: "Place an order.",
  path: "/api/orders",
  access: "user",
  db: { read: ["products"], write: ["orders"] },
  input: schema.object({
    sku: schema.string().max(20).describe("Product code, such as A1"),
    quantity: schema.int().min(1).max(100),
  }),
  output: schema.object({ id: schema.int(), total: schema.int().describe("In cents") }),
  errors: {
    unknown_sku: { status: 404, message: "There is no product with this code" },
    above_limit: { status: 409, message: "One order cannot have that many" },
    closed: { status: 409, message: "The shop takes no orders at the moment" },
  },
  scope: "orders:write",
  mcp: { expose: true },
  async handler({ input: { sku, quantity }, user, db, error, features, settings, track }) {
    if (features.closed) throw error("closed");
    if (quantity > settings.mostPerOrder) throw error("above_limit");
    const order = await db.first<{ id: number; total: number }>(
      sql`INSERT INTO orders (user_id, sku, quantity, total)
          SELECT ${user.id}, sku, ${quantity}, price * ${quantity} FROM products WHERE sku = ${sku}
          RETURNING id, total`,
    );
    if (!order) throw error("unknown_sku");
    track("conversion");
    track("purchase", quantity, { sku });
    track("total_spend", order.total);
    return order;
  },
});
