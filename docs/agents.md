# Agents

Users can connect AI agents, such as Claude, to an app, and let them call
some of its endpoints for them. The app is then an MCP server at `/mcp`, with
an OAuth server that asks the user what to allow.

## Expose endpoints

An endpoint becomes a tool for agents with `mcp`, a `description` and a
`scope`:

```ts
export default defineEndpoint({
  name: "orders.list",
  description: "List your orders, the newest first.",
  method: "GET",
  path: "/api/orders",
  access: "user",
  db: { read: ["orders"] },
  output: schema.array(schema.object({ id: schema.int(), total: schema.int().describe("In cents") })),
  scope: "orders:read",
  mcp: { expose: true, readOnly: true },
  async handler({ user, db }) {
    return await db.all(sql`SELECT id, total FROM orders WHERE user_id = ${user.id}`);
  },
});
```

- The tool has the endpoint's name, description and schemas. Describe the
  fields that need it, with `.describe()`: agents read that.
- `readOnly: true` tells agents that the tool changes nothing, and it is
  enforced: the endpoint can only read the database. `check` warns when such
  an endpoint uses `fetch`, which the server cannot judge.
- The scopes come from `scopes` in `app.config.ts`, with the descriptions
  that users see when an agent asks for them.
- An agent acts for one user, and can never do more than that user. Each call
  is checked against the user's role, the scopes that the user allowed, and
  the endpoint's own rules.

`dev` lists the tools, at `http://localhost:3000/mcp`.

## How users connect

1. The user gives the agent the address that their account page shows, such
   as `https://shop.example/mcp`.
2. The agent sends them to the app's consent screen. It shows who made the
   agent, as far as the app can tell, and what it asks to do. The user picks
   the permissions and for how long.
3. The agent calls tools. If one needs a scope that the user did not allow,
   the agent gets HTTP 403, and can ask the user for more.
4. On `/auth/agents`, linked from the account page, the user sees each agent,
   what it may do and what it did lately, and can take permissions away or
   disconnect it.

Agents identify themselves with a document at an `https` address, their
client ID, as the MCP specification describes. Agents that can only register
themselves anew with each server cannot connect. An agent that runs on the
user's own computer cannot prove who it is, so the consent screen says so.

Changing a password can end the user's agents, and disabling an account ends
them. A restore of a snapshot ends all of them.

## For the operator

The dashboard's Agents MCP screen turns agents off for the whole app, for a role,
or for one tool, and shows every user's agents, which admins can disconnect.
`my-app users` lists each user's agents, and `my-app users disconnect EMAIL`
ends them.

Agents get at most 120 calls a minute each, and each endpoint's `perMinute`
counts for each agent too. The log and the dashboard show which calls came
from agents, with `via: "agent"`.

## In tests

```ts
test("an agent lists the user's orders", async ({ app }) => {
  const agent = app.agentFor("staff", { scopes: ["orders:read"] });
  const orders = await agent.call("orders.list");
  expect(orders).toEqual([]);
});
```

`agentFor` goes through the same checks as a real agent, and throws what the
agent would see. See [Testing](testing.md).

## The admin MCP

The dashboard has an MCP server of its own, for the operator's agent, at
`/mcp` on the dashboard's address. It can only read: the overview, logs,
metrics, the audit trail, endpoints, the tables without their rows, settings
and users. Owners make tokens for it on the Agents MCP screen.
