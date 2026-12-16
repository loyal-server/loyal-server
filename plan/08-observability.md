# 08: Observability

**Goal:** answer "what happened and why is it slow?" without external services.

## Scope

- Structured logs from the server and from endpoint `log` calls, tied together by request ID.
- Metrics per endpoint: request count, errors, latency percentiles, limit hits. Also isolate memory and database write wait.
- An audit trail of admin actions: who changed which user, setting, gate or row.
- Retention by age and size, and log output to stdout as JSON for external tools.
- A per-user activity record of agent calls: which agent, which tool, when, and the result. Phase 10 shows it to users.

## Approach

- Writes are batched to the telemetry database. Under pressure, drop log entries and count the drops rather than slow down requests.
- Audit entries are never dropped, and are stored in the system database.
- Sensitive schema fields can be marked so they are redacted from logs. Request bodies are not logged by default.
- Stack traces map back to the original TypeScript.

## Done when

- A failing request in the example app can be traced from its ID to the TypeScript line that failed.
- A load test shows the cost of logging, and it is acceptable against the phase 05 benchmarks.
- Retention is tested with a full telemetry database.
