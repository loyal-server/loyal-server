# 09: Admin dashboard

**Goal:** a minimal, clean interface for running one server instance.

## Screens

- **Overview:** health, traffic, errors, version, environment name.
- **Endpoints:** every definition, its schema and access rule, with a generated form to call it.
- **Data:** browse and edit tables, run queries, see migration history, take and restore snapshots.
- **Users:** accounts, roles, permissions, sessions, tokens.
- **Agents:** connected agents, their grants, and switches to turn off access. Built in phase 10.
- **Settings:** app settings and feature gates.
- **Logs and metrics.**
- **Audit trail.**

## Approach

- Admin accounts are separate from app users. The first one is made with a one-time code that is printed at startup, with no default password. Signing in needs a passkey or a second factor. Both were moved here from phase 07.
- The dashboard is a static client built with our own toolchain, using an admin API implemented in Rust. This tests the product without giving app code a route to admin functions.
- Endpoint forms are generated from JSON Schema, with a raw JSON editor for shapes the form cannot express.
- Calls from the test form really run. Show the environment name prominently, and ask for confirmation before calling an endpoint that changes data in production.
- The query tool is read-only by default. Writing needs a separate permission and is audited.
- Values from app data are always treated as untrusted text, since a stored script running in the dashboard would have admin rights.

## Done when

- Every task in the phase 01 deploy and rollback flows that needs a person can be done here or from the CLI.
- It is usable by keyboard and passes an automated accessibility check.
- **Milestone 3:** the example app can be operated without opening a database file by hand.
