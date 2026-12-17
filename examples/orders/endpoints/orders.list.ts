import { defineEndpoint, schema, sql } from "script-server";

export default defineEndpoint({
  name: "orders.list",
  description: "List your orders, the newest first.",
  method: "GET",
  path: "/api/orders",
  access: "user",
  db: { read: ["orders"] },
  output: schema.array(
    schema.object({ id: schema.int(), sku: schema.string(), quantity: schema.int(), total: schema.int().describe("In cents") }),
  ),
  scope: "orders:read",
  mcp: { expose: true, readOnly: true },
  async handler({ user, db }) {
    return await db.all<{ id: number; sku: string; quantity: number; total: number }>(
      sql`SELECT id, sku, quantity, total FROM orders WHERE user_id = ${user.id} ORDER BY id DESC LIMIT 100`,
    );
  },
});
