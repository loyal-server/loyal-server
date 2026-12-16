# After v1: Nested servers

**Goal:** mount one server under a path of another, and start the whole group with one command.

## Scope

- Declaring children in `app.config.ts`: mount path, executable or dev project, settings.
- The root's supervisor starts children, waits until each is ready, and stops them on shutdown.
- If any child fails to start, the root stops the others and exits with that child's error.
- Proxying over a local socket that other machines cannot reach.
- `dev` runs child projects with hot reload too.

## Approach

- Cycles are detected before anything starts.
- Children migrate their own databases. If a later child fails, earlier ones may already have migrated, so the [phase 01](../01-app-flows.md) rollback rule matters here.
- After startup, a crashed child is restarted with increasing delays. Its routes return 503 and the root keeps running.
- Children trust identity information only when the root has signed it.
- Each child is a full server with its own V8, so memory grows with each one. Measure and document it.

## Points to settle

- Whether the root's dashboard links to child dashboards or shows their status only.
- Whether child tools appear in the root's MCP list. If so, prefix their names with the mount path.
- How cookies and absolute URLs behave when a child is mounted under a path.

## Done when

- The example app mounts a second server, in dev and as executables.
- Tests cover child startup failure, a crash while running, and shutdown.
