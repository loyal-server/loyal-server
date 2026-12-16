# After v1: Per-action agent approvals

**Goal:** a user can require their approval before an agent performs a risky action, such as placing an order. The server enforces it, so it holds whatever the agent does.

In v1, users control agents through scopes, read-only defaults, the activity log and disconnecting. See [10-mcp.md](../10-mcp.md).

## Scope

- A third choice beside "allow" and "don't allow" when granting a scope: "ask me each time".
- Developers can mark an endpoint as always needing approval.
- A pending action shows the agent, the endpoint and the exact input. The user approves or rejects it.
- Approvals and rejections appear in the activity log.

## Points to settle

- What the agent receives while waiting, and how it gets the result. Check what the current MCP spec offers.
- How the user is notified: in the app, by email, or through the desktop client.
- How long a request stays valid. Suggest a short expiry, after which it counts as rejected.

## Approach

- An approval covers one call with one exact input, and can be used once.
- Access rules and input are checked again when the approved action runs, since things may have changed while it waited.
- Approval needs a signed-in browser or desktop session. An agent's token can never approve anything.

## Done when

- The example app has an order endpoint that an agent can request but only the user can approve.
- Tests cover expiry, changed input, reuse, and an agent trying to approve its own request.
