import { defineApp, schema } from "loyal-server";

export default defineApp({
  name: "orders",
  version: "0.1.0",
  metrics: {
    conversion: { description: "Orders made" },
    purchase: { description: "Items ordered", by: ["sku"] },
    total_spend: { description: "Spent", unit: "money" },
    sign_in_clicked: { description: "Went to sign in", from: "page" },
  },
  roles: ["customer", "staff"],
  signIn: { signUp: "open", password: true, passkeys: true, tokens: true, google: true, github: true },
  scopes: {
    "orders:read": { access: "read", description: "See products, prices and your orders" },
    "orders:write": { access: "write", description: "Place orders for you" },
  },
  settings: {
    mostPerOrder: schema.int().min(1).max(100).default(100).describe("How many of a product one order can have"),
  },
  features: {
    closed: "Take no new orders, such as during a stocktaking",
  },
});
