# 10: Agent access (MCP)

**Goal:** a person using an app built on this server can connect their own AI agent to it, decide exactly what the agent may do, see what it did, and cut it off. The developer gets this by describing endpoints well, without writing an MCP server or an OAuth flow.

This is the main reason to choose this project, so earlier phases should protect it when scope is tight.

## Two separate MCP services

| | App MCP | Admin MCP |
|---|---|---|
| Who connects | Any app user's agent | The operator's agent |
| Tools | Endpoints the developer exposes | Logs, metrics, schema, settings, users |
| Address | Public listener | Admin listener, localhost by default |
| v1 scope | Full | Read-only |

They never share tokens. An app token cannot reach an admin tool, even if the user is also an admin.

## Three gates for every app tool

1. **Developer:** the endpoint opts in through `mcp.expose` and names the `scope` it needs.
2. **Operator:** the dashboard can turn off agent access for a tool, a role or the whole app at once.
3. **User:** grants specific scopes to a specific agent.

A call must pass all three, plus the endpoint's normal `access` rule. An agent can never do more than its user could.

## Scope

- Streamable HTTP MCP service generated from the endpoint registry, with the same validation, limits and logging as HTTP calls.
- A built-in OAuth 2.1 authorization server: discovery, PKCE, client registration, refresh and revocation.
- A consent screen in plain language, built from endpoint descriptions, which apps can restyle but not weaken.
- A "Connected agents" page for users: current grants, recent activity, expiry, disconnect.
- The same view for operators across all users, in the dashboard.

## Approach

- Follow the [2026-07-28 authorization spec](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization). Tokens are valid only for the service they were issued for.
- Support Client ID Metadata Documents, which Claude uses by default when the server advertises them. Skip the deprecated Dynamic Client Registration: spike F did not need it. Fetching a client's metadata URL is a request to an address a stranger chose, so it gets the same address checks as endpoint `fetch`.
- Use [rmcp](https://crates.io/crates/rmcp) for the protocol, without MCP sessions. Permission checks run before it, since only an HTTP 401 or 403 makes a client ask the user.
- Each user has one grant per agent. Tokens point at it and carry no permissions themselves.
- A call the user's role does not allow gets a tool error, not a request for more access.
- Decide how to treat a refresh token used twice by accident, such as after a lost reply.
- Read and write scopes are separate, and consent defaults to read only.
- Tool results may contain text written by other users that tries to instruct the agent. We cannot prevent that, so limit the damage: narrow scopes, rate limits per grant, and a visible activity log.

## Not in v1

- Requiring the user's approval for each risky call: [later/agent-approvals.md](later/agent-approvals.md).
- Write tools in the admin MCP. They come only with the [Tauri app](later/tauri-client.md).

## Done when

- A non-developer connects a mainstream agent to the example app, grants read access, adds write access later, sees the activity and disconnects it.
- Claude Code, claude.ai and our own agent harness all work. Other clients are best effort.
- Tests confirm the admin MCP has no tool that changes anything.
- Tests cover each gate failing on its own, token reuse across services, revocation during a session, and a malicious client metadata URL.
- A developer exposes an existing endpoint to agents by changing only its definition.
