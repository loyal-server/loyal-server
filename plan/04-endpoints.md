# 04: Endpoints

**Goal:** a definition format that drives validation, documentation, the dashboard test UI and MCP from one source.

## Proposed shape

```ts
export default defineEndpoint({
  name: "orders.create",
  description: "Create an order for the signed-in user.",
  method: "POST",
  path: "/api/orders",
  access: { roles: ["customer"] },
  input: schema.object({ sku: schema.string(), quantity: schema.int().min(1) }),
  output: schema.object({ orderId: schema.string() }),
  mcp: { expose: true, scope: "orders:write", readOnly: false },
  async handler({ input, user, db, log }) { /* ... */ },
});
```

## Scope

- Discovery and registration at startup. Duplicate names, duplicate routes or invalid schemas abort startup.
- Schemas convert to JSON Schema, the format MCP and the dashboard forms use.
- Input is validated before the handler runs, and output before it is returned.
- TypeScript types for the handler and a typed client for the front end, both derived from the schema.
- Named scopes with plain-language descriptions, declared once per app. The consent screen in phase 10 shows these to users.
- A `reuse` option for busy endpoints that keep no user data in module state. Without it, every request gets a fresh runtime.
- Per-endpoint limits: time, memory, body size, concurrency.
- The first host APIs: logging, allowlisted `fetch`, crypto, time. `db` arrives in phase 06 and `user` in phase 07.

## Approach

- `access` is required. An endpoint with no access rule fails to register, so nothing becomes public by accident.
- Endpoints marked `readOnly` get a database connection that cannot write, so the label agents and users see is enforced.
- An exposed endpoint without a scope and a description fails to register.
- Handlers receive capabilities as arguments, which keeps them easy to test.
- The `fetch` allowlist is enforced in Rust, on every redirect and on the resolved IP address. Private network addresses are blocked unless declared.
- Top-level code runs once per server start, and what it computes is shared by every request (decision 32). Host functions, environment values and secrets are available only inside handlers, and the docs must say so.
- Every host function limits the size and number of its inputs. In spike B, an unlimited `log` let an app use 10 GB.
- Reuse an existing schema library if one is pure JS and converts cleanly to JSON Schema.

## Done when

- The example app has several endpoints, including one that fails validation and one that exceeds its limits.
- The registry can be exported as JSON.
- Tests cover attempts to bypass the `fetch` allowlist.
