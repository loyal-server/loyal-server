import { defineEndpoint, schema, sql } from "script-server";

export default defineEndpoint({
  name: "orders.all",
  description: "List the orders of everyone, the newest first.",
  method: "GET",
  path: "/api/orders/all",
  access: ["staff"],
  db: { read: ["orders"] },
  output: schema.array(
    schema.object({ id: schema.int(), user: schema.string().nullable(), sku: schema.string(), quantity: schema.int() }),
  ),
  async handler({ db }) {
    return await db.all<{ id: number; user: string | null; sku: string; quantity: number }>(
      sql`SELECT id, user_id AS user, sku, quantity FROM orders ORDER BY id DESC LIMIT 100`,
    );
  },
});
