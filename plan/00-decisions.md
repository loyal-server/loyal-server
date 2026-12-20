# Decisions

Settled on 2026-12-15. Changing one of these means revisiting the phases listed beside it.

| # | Decision | Why | Affects |
|---|---|---|---|
| 1 | Endpoints run on **V8 through `deno_core`** | JIT speed, with the event loop and module loading already built. It exposes only the host functions we add. | 02-05 |
| 2 | Builds **attach the app to a prebuilt runtime binary** | Fast builds, no Rust toolchain for users, and everyone runs the same tested runtime. | 02, 03, 11 |
| 3 | Threat model: **the developer is trusted, their npm dependencies may not be** | Sets the sandbox goal: limit what a bad package or exploited endpoint can reach. Hosting strangers' code is out of scope. | 02, 04, 05 |
| 4 | Scale target: **one machine, many cores** | Fits SQLite, which allows one writer at a time per database file. | 05, 06 |
| 5 | Nested servers are **child processes; the root proxies to them** | Each child keeps its own databases, limits and crash boundary. After v1. | [later](later/nesting.md) |
| 6 | Outbound `fetch` is **limited to hosts declared in app config** | A bad dependency cannot send data to an arbitrary host. | 04 |
| 7 | npm packages must be **pure JS**. Node built-ins and native addons fail the build | Avoids a Node compatibility layer. | 03 |
| 8 | Front end: **any framework, static output, no SSR in v1** | Keeps the project to a server, not a UI framework. | 03, 05 |
| 9 | The Tauri app is a **client for a remote server** | One source of truth for data and auth. After v1. | [later](later/tauri-client.md) |
| 10 | **Each environment is a separate instance** with its own databases, secrets and dashboard | A staging bug cannot touch production data. | 01, 06, 09 |
| 11 | The **same built executable** is promoted from staging to production | What was tested is what ships. Environment values must be read at startup, never baked in. | 01, 03 |
| 12 | Auth in v1: **email + password, passkeys, OAuth/OIDC, API tokens** | | 07 |
| 13 | **MCP ships in v1** | Endpoint definitions already describe tools for agents. | 04, 10 |
| 14 | v1 is a **public open source release** | Naming, license, docs, stable APIs and a security policy are v1 work. | 11 |
| 15 | The differentiator is **agent access that app users control** | The closest competitor's MCP work serves administrators. See [risks.md](risks.md). | 04, 07, 10 |
| 16 | **Nested servers and the Tauri client are not in v1** | Nothing else depends on them, and it makes room for decision 15. | 11 |
| 17 | The **admin MCP is read-only**. Agents get admin write access only through the Tauri app, when that ships | A leaked token or misled agent cannot change a server. | 10, [later](later/tauri-client.md) |
| 18 | **Per-action approvals are not in v1** | Scopes, read-only defaults and revocation come first. | [later](later/agent-approvals.md) |
| 19 | **A short outage during upgrades is acceptable** in v1 | Avoiding it means running two versions against one database. | 01, 05 |
| 20 | Agent access lasts **90 days by default**; the user can change it | Forgotten connections end on their own. | 01, 10 |
| 21 | Migrations **not marked safe count as unsafe** to roll back | A forgotten marker causes a refusal, not damaged data. | 01, 06 |
| 22 | Developers need **npm only to add npm packages**, with install scripts off | Install scripts run outside our sandbox. | 01, 03 |
| 23 | The **admin dashboard is private by default**, reached through an SSH tunnel | Exposing it must be deliberate. | 01, 05, 09 |
| 24 | Supported agent clients are **Claude and our own agent harness** | We follow the MCP standard, but problems in other clients do not block a release. | 02, 10 |
| 25 | **App code runs in separate worker processes** that the server can kill | Some JS cannot be stopped any other way, as [spike B](../spikes/RESULTS.md#b-limits-partly-passed-so-app-code-needs-its-own-process) showed. Also limits what a V8 exploit can reach. | 02, 05, 06 |
| 26 | **One request at a time per runtime**, many runtimes per worker, one spare worker, killed 250 ms after a missed limit | Keeps requests from affecting each other. Measured in [spike C](../spikes/RESULTS.md#c-process-layout-pass). | 05 |
| 27 | **Every request gets a fresh runtime by default.** Reuse is an opt-in per endpoint | Leftover state cannot leak between users. Costs about 1 ms of CPU per request. | 04, 05 |
| 28 | **Workers are locked down by the operating system** before app code loads. If that fails, the server does not run app code | An attacker who escapes V8 finds no files, network or programs. Measured in [spike D](../spikes/RESULTS.md#d-os-sandbox-pass). | 05, 06, 11 |
| 29 | **The app is attached to a prebuilt runtime with `libsui`**, on every platform. Files are checked on first use, not at startup | One file on both systems, with startup independent of app size. Measured in [spike E](../spikes/RESULTS.md#e-executable-pass). | 03, 11 |
| 30 | **`rmcp` handles the MCP protocol.** The OAuth server is our own, and tokens point at a grant that holds the permissions | It handled both current protocol versions, and changes to a grant apply to the next call. Tested in [spike F](../spikes/RESULTS.md#f-agent-sign-in-works-locally-not-tried-in-claude). | 10 |
| 31 | Production runs on **Linux x64 and arm64, with kernel 5.13 and glibc 2.28 or later**. macOS arm64 is for development | The sandbox needs the kernel, and the prebuilt V8 needs glibc. Measured on arm64 in spikes D and E; x64 still has to be tested. | 02, 11 |
| 32 | **The app is loaded once per server start and saved in a V8 snapshot.** Each request starts from that copy | Keeps decision 27 affordable: 1 ms with Zod instead of 5 ms. Top-level code then runs once, not per request. Measured in [check G](../spikes/RESULTS.md#g-bundler-pass). | 04, 05 |
| 33 | **The CLI contains no V8.** It bundles with Rolldown and starts the prebuilt runtime for anything that runs app code | One engine to secure and test, and a smaller CLI. | 03, 11 |
| 34 | The built-in client build covers **TypeScript, JSX and CSS**. Other frameworks use their own build command, which needs Node | Vue, Svelte and Tailwind compile with JS tools. Narrows how decision 8 works, not what it allows. | 03 |
| 35 | **Endpoint schemas use our own `schema`, checked by the server**, not Zod or the worker | Zod's JSON Schema export silently drops custom rules, and a worker cannot be trusted to check itself. Handlers can still use Zod. | 04, 09, 10 |
| 36 | **Undeclared data is refused** in input and output | A secret field in a database row cannot slip out. | 04, 06 |
| 37 | **No background or scheduled jobs in v1** | They can get a `defineJob` of their own later. | 04 |
| 38 | **Environment values and secrets are built in phase 04** | `fetch` is of little use without an API key, and no phase had them. | 04, 05 |
| 39 | **The operator must set the public address** (`PUBLIC_URL`). Without it, the app answers only at `localhost` | Checks of host and origin, and later sign-in, need it. | 05, 07, 10 |
| 40 | **No TLS in v1.** A reverse proxy handles HTTPS | Certificates and renewal are security-critical work that proxies already do well. | 05, 11 |
| 41 | **No WebSockets or streamed answers from endpoints in v1** | Output is checked as a whole (decision 36), and a stream would get around that. | 05, 10 |
| 42 | **Strict browser rules by default.** An app lists what else its pages may load | A script that gets into a page cannot send data elsewhere. | 05 |
| 43 | **Every endpoint has a rate limit per client**, and a proxy on the same machine is trusted to name the client | Forgetting a setting must not block all visitors together. | 05, 07, 10 |
| 44 | **Every endpoint names the tables it reads and writes**, and the server enforces it. `GET` endpoints cannot write | A bad package or exploited endpoint reaches only those. | 06, 10 |
| 45 | **One app database** in v1, in SQL with no ORM | A transaction over several files is not safe against a power cut. | 06 |
| 46 | **A transaction can only use the database**, for at most 1 second | Only one write happens at a time, so a slow one holds up everyone. | 06 |
| 47 | **A finished write survives a power cut** | An answer such as "order placed" must stay true. Shared commits keep it fast. | 06 |
| 48 | **Migrations run when the server starts, after a snapshot** | Nobody can forget either. | 06, 11 |
| 49 | **Feature gates by role or share of users come with phase 07**, and are only on or off before | They need users. | 06, 07 |
| 50 | **No file uploads in v1** | They need streaming and safe serving, which is a phase of its own. | 06 |
| 51 | **An account exists only once its email address is proven**, for sign-up and invitations | Nobody can prepare an account with someone else's address. | 07 |
| 52 | **Each user has exactly one role**, and endpoints list the roles that may call them | Simpler than separate permissions. Several roles can come later. | 07, 09, 10 |
| 53 | **The developer must choose open or invited sign-up** | Guessing wrong either way is bad. | 07 |
| 54 | **Apps can restyle the server's sign-in pages, but not replace them** in v1 | npm packages in the front end must not see passwords, and consent must not be weakened. | 07, 10 |
| 55 | **Accounts of other providers are never linked silently** | Providers cannot vouch for every address they report. | 07 |
| 56 | **API tokens always have scopes and an end date** | A leaked token reaches only part of what its user can do. | 07, 10 |
| 57 | **Admin accounts come with the dashboard in phase 09.** Until then, operators manage users with `my-app users` | There is nothing to sign in to yet. | 07, 09 |
| 58 | **Admin accounts are kept in `admin.db`, outside snapshots** | A restore must not change who can run the server. | 09 |
| 59 | **Admins sign in only with passkeys**, and the operator's commands make new codes | A passkey is two factors in one; whoever runs commands on the machine is trusted anyway. | 09 |
| 60 | **Snapshots are restored only with the command** | A restore needs the server stopped. | 09 |
| 61 | **Agent grants and tokens are kept in `system.db`**, so a restore ends them | Access taken away after a snapshot must not come back. | 10 |
| 62 | **A refresh token used twice within 60 seconds, before its new pair is used, gets another pair.** Any other second use ends the grant's tokens | A lost reply should not sign an agent out; a stolen token should. | 10 |
| 63 | **The operator's agent switches are kept in `admin.db`, outside snapshots** | A restore must not turn agents back on. | 10 |
| 64 | **Agents see every tool their user's role may call.** A missing scope gets HTTP 403; a refusal by role or operator gets a tool error | Only a 403 makes a client ask the user, and asking cannot help with the others. | 10 |
| 65 | **Exposed endpoints take an object or nothing** | MCP tools must. | 04, 10 |
| 66 | **Agent calls are limited and logged per grant** | One agent must not use up another's limits, and its activity is shown on its own. | 10 |
| 67 | **The admin MCP uses tokens that owners make in the dashboard, and cannot query app data** | It is read-only and on a private listener; text in rows could instruct the operator's agent. | 10 |
| 68 | **The consent screen and Connected agents are the server's own pages** | Apps must not be able to weaken consent. | 10 |
| 69 | **Tests use agents built on `rmcp`. Claude Code and claude.ai are tried by hand** | Nothing registers servers with them or changes their settings. | 10 |
| 70 | **The new name is chosen first, and replaces `script-server` everywhere at once** | Nothing public should carry a name that is taken. | 11 |
| 71 | **License: MIT OR Apache-2.0**, without a CLA | Permissive and well understood; Apache-2.0 adds a patent grant. | 11 |
| 72 | **Releases are built only by GitHub Actions from a tag**, with checksums, a dependency list, attestations and notes. The CLI checks runtimes against checksums built into it | Nobody's own machine makes what strangers run. | 03, 11 |
| 73 | **Linux releases are built with glibc 2.28** (`manylinux_2_28`). macOS x64 is not in v1 | As spike E measured; Intel Macs are untested. | 11 |
| 74 | **Only our own CLI and development runtime are notarized** | Apps run on macOS only for development, where Gatekeeper does not check them. | 11 |
| 75 | **Security fixes ship as soon as they can; no times are promised** (changed in phase 12; it was 7 days, 2 if exploited). `check`, `build` and the dashboard warn from an advisory file; `UPDATE_CHECK=off` stops the server reading it | Every app must be rebuilt to get a fix, so operators must hear of it. | 11 |
| 76 | **Deployment: a printed systemd unit, and a tested Dockerfile** | The memory limit needs `Delegate=yes`; Docker is the common alternative. | 11 |
| 77 | **Security: threat model, fuzzing, a review by the maintainer before v1 (changed in phase 12; it was an outside review), and `SECURITY.md`. Fuzzing runs by hand (changed in phase 12)** | The OAuth server and the worker boundary are where mistakes cost most. | 11 |
| 78 | **What app code and operators touch follows semantic versioning**; the data folder is only upgraded forward | Developers must be able to upgrade without surprises. | 11 |
| 79 | **Docs are Markdown in the repository, and tests run the quick start and deployment guide** | Docs that are run stay true. | 11 |
| 80 | **The theme is data of each instance**: colors and a logo, changed while the server runs, moved between environments by export and import | Branding is the operator's, and needs no rebuild | 06, 09, [13](13-theme.md) |
| 81 | **App pages opt in to the theme**; the server adds nothing to their HTML. The app's `auth.css` wins on the server's pages | An app that changes nothing looks as before | [13](13-theme.md) |
| 82 | **Preact and its signals are built in** for pages, and a project's own copy wins. A new major version of them is a breaking change | One clear way to build a client without npm, and code written as for React behaves as expected | [17](17-client-jsx.md) |
| 83 | **Code records the app's metrics** with `track`, stored as sums per hour with no user. Pages can record only what is declared for them, once and without labels | Only the code knows what an order is worth, and anyone can send what a page sends | [20](20-kpis.md) |
| 84 | **A theme's sizes are percentages within limits.** Text sets the root font size, and padding and margin are factors that CSS applies itself | Sizes stay relative, no choice makes a screen unusable, and an app that ignores the factors still works | [13](13-theme.md) |

Decision 10 narrows the original "multi-environment app database management": each dashboard manages only its own environment.

## Out of scope for v1

Nested servers, the Tauri client, per-action agent approvals, background jobs, admin write access for agents, multi-tenant hosting of untrusted code, multi-machine clustering, server-side rendering, Node compatibility, a dashboard spanning environments.
