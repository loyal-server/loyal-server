import { defineSeed, sql } from "script-server";

// Only for `dev` and `test`. A finished app starts with what the migrations make.
export default defineSeed(async ({ db }) => {
  await db.batch([
    sql`INSERT INTO products (sku, price) VALUES ('C3', 4000)`,
    sql`INSERT INTO orders (sku, quantity, total) VALUES ('A1', 2, 500), ('C3', 1, 4000)`,
  ]);
});
