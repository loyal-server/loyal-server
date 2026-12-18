# 10: Agent access (MCP)

> **Design approved 2026-12-18.**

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

## Main choices

Decision 30 stands: `rmcp` for the protocol, without MCP sessions; the OAuth server is our own; tokens point at a grant that holds the permissions. These are the choices that [spike F](../spikes/RESULTS.md#f-agent-sign-in-works-locally-not-tried-in-claude) left open.

1. **Grants and agent tokens live in `system.db`**, next to users, sessions and API tokens, so they are part of snapshots. A restore ends them all, as it ends sessions and API tokens, so access taken away after the snapshot does not come back.
2. **Access tokens last 1 hour. Refresh tokens are replaced at each use, and last as long as the grant.** A refresh token used a second time within 60 seconds, while the pair from its first use has not been used yet, gets a new pair, and that unused pair ends: this is a reply lost on the way. Any other second use ends every token of the grant, and the agent must connect again. The grant itself stays, so the user sees what happened.
3. **The operator's switches live in `admin.db`, outside snapshots**, like admin accounts. Agent access can be off for the whole app, a role or a tool. A restore cannot turn agents back on. Switches are changed by admins in the dashboard, and are in the audit trail.
4. **An agent sees every tool that its user's role may call and the operator allows, also those outside its scopes.** A call that lacks a scope gets HTTP 403 with `insufficient_scope`, before `rmcp`, so the client sends the user to the consent screen. A call that the role or the operator does not allow gets a tool error that says so, since approving more could not help.
5. **Exposed endpoints take an object or nothing**, as MCP tools must. The build fails otherwise. Outputs that are objects become `structuredContent` with an `outputSchema`; all outputs also come as JSON text, for clients that read only text.
6. **Limits count per grant.** An endpoint's calls per minute are counted for each grant, not each network, and one grant can make at most 120 calls a minute in all. Agent calls are in the logs with the way `agent` and the grant, which the activity lists come from.
7. **The admin MCP is on the admin listener at `/mcp`, with tokens that owners make in the dashboard**, not OAuth. A token is read-only because every admin tool is, lasts 90 days by default, and is listed, revocable and in the audit trail. Its tools are the overview, logs, metrics, audit trail, endpoints, tables and columns, settings and users. It has no queries of app data: text in rows could instruct the operator's agent, and schemas and logs are what an operator's agent needs.
8. **The consent screen and the Connected agents page are the server's own pages**, styled by the app's `auth.css` like sign-in, as decision 54 says. The consent screen cannot hide the agent's origin, the permissions, or the warning for agents that cannot prove who made them.
9. **Tests use agents built on `rmcp`'s client**, in Rust tests and in a scripted run with Chrome for the pages. Claude Code and claude.ai are tried by hand, by whoever owns the accounts: nothing here registers a server with them or changes their settings.

## Details

### Addresses

| Path | What |
|---|---|
| `/mcp` | The app MCP. POST only, with JSON answers and no SSE |
| `/.well-known/oauth-protected-resource/mcp` | Names the authorization server and the scopes |
| `/.well-known/oauth-authorization-server` | Endpoints, PKCE `S256`, and `client_id_metadata_document_supported` |
| `/oauth/authorize` | Sign in if needed, then the consent screen |
| `/oauth/token` | Codes and refresh tokens |
| `/oauth/revoke` | Ends a token, as agents do when they disconnect |
| `/auth/agents` | Connected agents, for the signed-in user |

Tokens are valid only for this app's `/mcp`, named by `PUBLIC_URL`, as the `resource` parameter says. Without `PUBLIC_URL`, only `localhost` works, for `dev` and agents on the same computer.

### Clients

- A client ID is the HTTPS address of its metadata document. It is fetched only after the user has signed in, with the address checks of endpoint `fetch`, at most 5 seconds and 64 kB, and kept for an hour.
- The return address must be listed in the document, exactly. A return to `localhost` or `127.0.0.1` with any port is allowed only for documents that say the client runs on the user's computer, and those show "We can't verify who made this agent".
- "From" is the host of the client ID. Look-alikes and claims in the document's name are shown as the host says, not as the name says.

### One call

1. No token, or one that is unknown, ended or for another app: 401 with `WWW-Authenticate` naming the resource metadata.
2. The user is disabled: 401, so the agent can tell the user.
3. Agent access is off for the app: the tool list is empty and calls get a tool error.
4. `tools/list` lists exposed endpoints that the user's role may call, minus those off for the role or the tool, with descriptions, input schemas and `readOnlyHint`.
5. `tools/call` without the scope: 403 `insufficient_scope` naming it. Not allowed for the role, or switched off: a tool error. Then the endpoint's own checks, limits and errors, as an HTTP call. Declared errors and invalid input become tool errors with their messages.

### Consent

As in [flow 1](01-app-flows.md#1-connect-an-agent): read scopes ticked, write scopes unticked, and "Access ends after" 7, 30, 90 or 365 days, 90 by default. Asking for more shows what the agent has, ticked, and what it asks for, unticked. Cancel tells the agent `access_denied` and saves nothing. Each grant is in the audit trail as the user's own change: `agent.connect`, `agent.change` and `agent.disconnect`.

### Connected agents

Each agent with its origin, what it can do, when it connected, was last used and ends, and its last 20 calls of the past week, from the logs. Users can remove a permission or disconnect. Changing a password asks whether to disconnect agents too, as it already asks about API tokens.

### For operators

The dashboard gets an **Agents** screen: the switches, every grant of every user with its activity, and disconnecting any of them, for admins. Owners make and end admin MCP tokens there too. `my-app users` shows each user's agents, and `my-app users disconnect EMAIL` ends them.

### For developers

`dev` lists the tools after the address of the app, as [flow 2](01-app-flows.md#2-expose-an-endpoint-to-agents) shows. Tests get `app.agentFor(role, { scopes })`, a caller that goes through the same three gates and returns tool errors as thrown errors with their messages.

## Steps

Each step ends with tests on macOS and Linux, as before.

1. **Grants and the OAuth server.** Tables, metadata, client documents with their checks, codes with PKCE, tokens and their rotation, revocation, and the consent screen. The attacks of spike F become tests. *Built:* `grants`, `agent_codes` and `agent_tokens` in `system.db`; a restore deletes all three. A grant is one per user and agent; asking again changes it and keeps its ID. Codes last 60 seconds, are bound to the agent, the return address and the PKCE challenge, and a second use, or a wrong verifier, uses them up; a second use also ends the grant's tokens. A refresh token is remembered for 30 days after its use, to notice a second one. Consent screens are kept in memory for 10 minutes, only for the user who saw them, and post to `/oauth/authorize`; its CSP adds the agent's origin to `form-action`. Agents' documents are fetched with the app's own fetcher, so `dev test` answers them too. Without `PUBLIC_URL`, documents on `localhost` or `127.0.0.1` are accepted as well, for agents on the same computer; the end-to-end test uses one. Revoking a refresh token ends the grant, as `agent.disconnect`; an access token ends alone. `oauth` joins the reserved paths.
2. **The app MCP.** `/mcp` from the endpoint registry, the gates and their answers, limits per grant, logs, `dev`'s list, and `app.agentFor` in tests. *Built:* `/mcp` takes POST only, one message at a time, and goes to `rmcp` without sessions and with JSON answers. The gate before it reads the token, the role and the scope, and counts limits: 120 calls a minute per grant, and each endpoint's `perMinute` per grant too. A call over a limit, or one that the role does not allow, reaches `rmcp` with a refusal that becomes a tool error. Tools run in a task of `rmcp`'s own, so they enter the request's scope again and hand back what the log needs. Endpoints see `via: "agent"`. Requests in `telemetry.db` get a `grant_id` column and the way 3, `agent`. A tool error's text is the endpoint's message, with the request ID. `dev` lists the tools after the app's address. `app.agentFor(role, { scopes, name })` returns the tool's output, and throws what the agent would see. rmcp's client sends only https addresses of documents as such, so the test agent names its local document as a registered client ID.
3. **Connected agents.** The user's page, removing permissions, disconnecting, and what roles, disabled accounts, passwords and restores do to grants. *Built:* `/auth/agents`, linked from the account page, shows each agent's name, origin, permissions, dates and its last 20 calls of the past week from `telemetry.db`, by grant. Removing a permission applies at once, since tokens only point at the grant; removing the last one disconnects. Both are in the audit trail as the user's own changes. A new password can disconnect agents, asked as for API tokens. Disabling an account deletes its grants, so enabling it brings none back; the dashboard and `users disable` say so. Deleting a user deletes them with it, and a restore deletes them all. A role that changes keeps the grant: calls are checked against the role each time, and the page marks permissions that the role no longer allows.
4. **The operator's side.** The Agents screen, the switches, disconnecting, and `my-app users`. *Built:* switches are rows of what is off in `admin.db`, for the app, a role or a tool; the server reads them for each message to `/mcp`, and if it cannot, treats everything as off. A tool that is off, or every tool for a role or the app, is left out of the list, and calls to it get a tool error saying that more access would not help, before the scope is checked. The **Agents** screen shows the switches, which admins change, and every user's agents with their calls and failures of the past week, which admins can disconnect. What a later version no longer has stays listed while it is off, so that it can be turned on. Switches and disconnections are in the audit trail as `agents.switch` and `agents.disconnect`. `my-app users` lists each user's agents under them, and `my-app users disconnect EMAIL` ends them all, as `users.disconnect`. The accessibility check covers the screen.
5. **The admin MCP.** Tools, tokens and their screen, and tests that no tool changes anything. *Built:* `/mcp` on the admin listener, with the dashboard's own checks of the host, POST only, and no requests from web pages. Its eight tools, `overview`, `logs`, `metrics`, `audit`, `endpoints`, `tables`, `settings` and `users`, are each a `GET` of the dashboard's API with their arguments as the query, and a request that a token makes reads as a viewer whoever made it, so that the dashboard's own role checks refuse anything more. `tables` shows tables, columns, migrations and snapshots, never rows. Tokens are in `admin.db`, at most ten for each admin, and end with their admin. Owners make them on the Agents screen for 7, 30, 90 or 365 days, 90 by default, see them listed with when they were last used, and end them, as `admin.token` and `admin.token-end`. A token is shown once, with the address and an example command for Claude Code to copy. In development there are none, since nobody signs in. A test calls every tool with an `rmcp` client and finds every file of the data folder as it was, but `admin.db`, where tokens note their use.
6. **Done.** [Flow 1](01-app-flows.md#1-connect-an-agent) end to end with the example app and an `rmcp` agent, in Chrome for the pages, then the checks under "Done when". Claude Code and claude.ai are left for a person to try. *Built:* a test bundles the example as `build` does and goes through flow 1 with an `rmcp` agent: the address on the account's page, the consent screen for reading, a tool call, the 403 for placing an order, allowing more, the review with its calls, the operator turning agents off and the page saying so, removing a permission, disconnecting, and a disabled account. Another test changes a user's role while their agent is connected. The dashboard's check in Chrome now also follows flow 1 in the browser: an invitation link, a new password, the consent screen, an agent of its own that calls two tools, Connected agents and the account page, with axe and the keyboard, light and dark; with `SCREENSHOTS` it keeps pictures of each page. The Connected agents page says when the operator has turned agents off, for the app, the user's role or some tools, which the first steps had left out.

## Not in v1

- Requiring the user's approval for each risky call: [later/agent-approvals.md](later/agent-approvals.md).
- Write tools in the admin MCP. They come only with the [Tauri app](later/tauri-client.md).

## Done when

*Checked 2026-12-18:* the harness, the admin MCP's tests, every gate on its own, tokens tried on the other service, disconnecting while an agent is connected, malicious documents, and an endpoint exposed by its definition alone are all tested. A non-developer with a mainstream agent, Claude Code and claude.ai are left for a person to try by hand.

- A non-developer connects a mainstream agent to the example app, grants read access, adds write access later, sees the activity and disconnects it.
- Our own agent harness works, and Claude Code and claude.ai work when a person tries them by hand. Other clients are best effort.
- Tests confirm the admin MCP has no tool that changes anything.
- Tests cover each gate failing on its own, token reuse across services, revocation during a session, and a malicious client metadata URL.
- A developer exposes an existing endpoint to agents by changing only its definition.
