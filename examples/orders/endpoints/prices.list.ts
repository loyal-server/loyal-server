import { defineEndpoint, schema, sql } from "script-server";

export default defineEndpoint({
  name: "prices.list",
  description: "List products and their prices.",
  method: "GET",
  path: "/api/prices",
  access: "public",
  db: { read: ["products"] },
  input: schema.object({
    most: schema.int().min(0).optional().describe("Leave out products above this price, in cents"),
  }),
  output: schema.record(schema.int().describe("In cents")),
  // Safe, because nothing outside the handler ever changes.
  reuse: true,
  scope: "orders:read",
  mcp: { expose: true, readOnly: true },
  async handler({ input: { most = null }, db }) {
    const products = await db.all<{ sku: string; price: number }>(
      sql`SELECT sku, price FROM products WHERE ${most} IS NULL OR price <= ${most} ORDER BY sku`,
    );
    return Object.fromEntries(products.map(({ sku, price }) => [sku, price]));
  },
});
