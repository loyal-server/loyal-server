import { defineApp } from "script-server";

export default defineApp({
  name: "orders",
  version: "0.1.0",
  scopes: {
    "orders:read": { access: "read", description: "See products and prices" },
    "orders:write": { access: "write", description: "Place orders for you" },
  },
});
