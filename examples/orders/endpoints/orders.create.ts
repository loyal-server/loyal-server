import { defineEndpoint, schema, sql } from "script-server";

export default defineEndpoint({
  name: "orders.create",
  description: "Place an order.",
  path: "/api/orders",
  access: "public",
  db: { read: ["products"], write: ["orders"] },
  input: schema.object({
    sku: schema.string().max(20).describe("Product code, such as A1"),
    quantity: schema.int().min(1).max(100),
  }),
  output: schema.object({ id: schema.int(), total: schema.int().describe("In cents") }),
  errors: {
    unknown_sku: { status: 404, message: "There is no product with this code" },
  },
  mcp: { expose: true, scope: "orders:write" },
  async handler({ input: { sku, quantity }, db, error }) {
    const order = await db.first<{ id: number; total: number }>(
      sql`INSERT INTO orders (sku, quantity, total)
          SELECT sku, ${quantity}, price * ${quantity} FROM products WHERE sku = ${sku}
          RETURNING id, total`,
    );
    if (!order) throw error("unknown_sku");
    return order;
  },
});
