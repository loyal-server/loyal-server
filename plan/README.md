# loyal-server plan

The project was called `script-server` until 2026-12-18, when it was renamed to `loyal-server` (see [11-release.md](11-release.md)).

**What it is:** a locked-down, opinionated app server. A developer writes a website and its endpoints in JS/TS. The CLI compiles them into one headless server executable with static file serving, endpoints, SQLite, user management, an admin dashboard and MCP built in.

**Why choose it:** every app built on it is ready for agents. Users can connect their own AI agents to the app, control what those agents may do, and revoke access, without the developer building any of that. See [10-mcp.md](10-mcp.md).

**What it is not:** a general-purpose JS runtime. App code has no filesystem, process or host access.

The original notes are in [pre.plan.md](pre.plan.md). Where they differ from this folder, this folder wins.

## How to read these files

- [00-decisions.md](00-decisions.md) holds what is settled, and why.
- [risks.md](risks.md) holds known blockers and the open questions, each with the phase that must answer it.
- Each numbered file is one implementation chunk: goal, scope, approach, done-when.
- "Approach" sections are proposals until that phase starts. Only 00-decisions.md is settled.

## Phases

| # | Phase | Depends on |
|---|---|---|
| 01 | [App flows](01-app-flows.md): connecting an agent, then develop, test, git, release, deploy, promote, roll back | none |
| 02 | [Runtime spikes](02-runtime-spikes.md): six throwaway tests of the risky parts | none |
| 03 | [Build toolchain](03-build-toolchain.md): CLI, TS compile, bundling, executable, dev server | 01, 02 |
| 04 | [Endpoints](04-endpoints.md): definition format, registry, execution | 02, 03 |
| 05 | [HTTP server](05-http-server.md): static files, routing, process model, limits | 04 |
| 06 | [Data](06-data.md): SQLite, migrations, backups, settings, feature gates | 04, 05 |
| 07 | [Auth](07-auth.md): users, sessions, roles, passwords, passkeys, OAuth, tokens | 06 |
| 08 | [Observability](08-observability.md): logs, metrics, audit trail | 05, 06 |
| 09 | [Admin dashboard](09-admin-dashboard.md) | 06, 07, 08 |
| 10 | [Agent access](10-mcp.md): app MCP, user consent, read-only admin MCP | 04, 07, 08, 09 |
| 11 | [Release](11-release.md): CI/CD, security review, docs, naming, manual testing | all |
| 12 | [Finishing v1](12-v1.md): what is left before 1.0, and what the owner needs ready | 11 |
| 13 | [Theme](13-theme.md): colors, logo, light and dark | 09 |
| 14 | [Overview](14-overview.md): charts and what needs attention | 09 |
| 15 | [Alerts](15-alerts.md): rules over the metrics, shown in the dashboard | 09, 14 |
| 16 | [App card](16-app-card.md): the app, its screenshots, and who is active | 14 |
| 17 | [Built-in Preact](17-client-jsx.md): JSX and signals for pages | 03 |
| 18 | [Dashboard layout](18-admin-layout.md): cards, menu, app card, page views, endpoint charts | 14 |
| 19 | [Tables and SQL](19-tables-and-sql.md): search, sort and filter, tabs, an editor | 09 |
| 20 | [KPIs](20-kpis.md): the app's own metrics and funnel | 14 |

After v1: [admin site changes](later/admin-polish.md), [nested servers](later/nesting.md), the [Tauri client](later/tauri-client.md), [per-action agent approvals](later/agent-approvals.md), [Wasm, policy and dependency views](later/policy-and-wasm.md), and [client JSX and signals](later/client-jsx.md).

## Changes from the original order

- Runtime spikes are new and come early, because a failure there changes the rest of the plan.
- Databases and auth moved ahead of the admin dashboard, which needs both.
- Nested servers and the Tauri client moved to after v1.
- The example app is not its own phase. It starts in phase 04 and each later phase must add a feature to it.
- CI starts in phase 03 with the first real code. Phase 11 covers release pipelines only.

## Milestones

1. **Walking skeleton (01-05):** the example app compiles to one executable that serves a page and a validated endpoint.
2. **Useful app (06-07):** the example app has data, migrations and signed-in users.
3. **Operable (08-09):** it can be run and debugged from the dashboard.
4. **v1 (10-11):** users can connect their own agents, then public release.
