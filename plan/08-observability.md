# 08: Observability

> **Design approved 2026-12-18.**

**Goal:** answer "what happened and why is it slow?" without external services.

## What was tried

On a Mac, 2026-12-18, with SQLite as the server uses it:

| Question | Result |
|---|---|
| How fast can one row per request be stored, in batches of 500? | 1.7 million rows/s with IDs that grow with time, but only 40,000/s with random IDs, which is close to what endpoints serve |
| How much disk does a request take? | 95 bytes, so 1 GB holds about 10 million requests |
| How long does the slowest 1% of the last 100,000 requests take to find? | 30 ms, without any summary tables |
| How long does deleting the oldest 100,000 take? | 25 ms |

## Main choices

1. **Every request gets an ID**, which the answer carries as `x-request-id`, and errors also in their JSON. Whoever reports a problem can give it. The ID grows with time, which makes storing it 40 times faster, and has random parts, so it tells little about how busy the app is.
2. **Telemetry is in `telemetry.db`** in the data folder: one row per request, and the log lines tied to it. Snapshots leave it out, and restores never change it. Deleting it loses nothing that the app needs.
3. **Telemetry never slows down requests.** One thread writes it in batches. If it falls behind, or the disk is full, entries are dropped and counted, and the count is shown with the metrics.
4. **The audit trail is in a file of its own, `audit.db`, and not in `system.db`** as planned before. A restore puts back an older `system.db`, which would erase the record of what happened since, including the restore. Audit entries are written before the action counts as done, so none is ever dropped. If one cannot be written, the action fails.
5. **Stored are facts about requests, not their content.** No bodies, no query strings, no IP addresses and no email addresses: only the user's ID. The earlier idea to mark sensitive fields for redaction is dropped, since nothing would use it. What app code writes with `log` is stored as it is, without secrets from `env`, as now.
6. **Readable text on a terminal, JSON lines otherwise**, on the error output as now. `LOG_FORMAT=json` or `text` chooses. Debug lines appear only in `dev`, or with `LOG_LEVEL=debug`.
7. **The operator reads it with commands** until the dashboard of phase 09: `my-app logs`, `my-app stats` and `my-app audit`. They also work while the app runs. There is no Prometheus endpoint in v1.

## Details

### Requests

Each row has the time, endpoint or page, method, status, error code, how long it took, how long it waited for a worker and for the database to write, the worker's memory after the call, bytes in and out, and the user's ID and way (browser, token, later agent).

- Static files are counted per minute, not stored one by one, except those that fail. Otherwise a page with 50 files would make 50 rows.
- A trusted proxy's own `X-Request-Id` is stored next to ours, to find the request in the proxy's log.
- Errors of handlers keep their stack, with positions in the TypeScript files, as `dev` shows them now.

### Metrics

For each endpoint and minute: calls, errors, limits that were hit, and how long calls took, in steps fine enough for the median, 95% and 99%. These summaries are kept for 90 days and take little space. Recent ones come straight from the requests.

### Retention

14 days and 1 GB by default, changed with `TELEMETRY_DAYS` and `TELEMETRY_MB`. The oldest go first, checked every minute. Audit entries are kept for 2 years, `AUDIT_DAYS`.

### Audit

| Who | What |
|---|---|
| The operator, with the name of the system user | `users`, `settings`, snapshots, restores, migrations |
| A user, for their own account | Password changed or reset, passkeys, tokens and linked accounts added or removed |
| An admin, from phase 09 | Everything they change, including rows of the app's tables |

Failed sign-ins are not audit entries, since an attacker could make millions. They are counted with the metrics.

### Commands

```
$ my-app logs                      # The last requests and lines
$ my-app logs --request 01J9...    # One request, with its lines and error
$ my-app logs --endpoint orders.create --errors --since 1h
$ my-app stats                     # Each endpoint: calls, errors, p50, p95, p99, limits
$ my-app stats --since 7d
$ my-app audit --user sam@a.example
```

`dev` shows the same lines as now, with the request's ID.

### Activity of agents

Phase 10 adds which agent called which tool for which user. It is shown to that user, so it belongs with the audit trail, not with telemetry that can be dropped.

## Steps

Each ends with something that runs:

1. **Request IDs and the log.** IDs in answers and errors, levels, JSON lines, and the request's ID on every line. *Built:* 13 letters of Crockford's base 32, from the time in milliseconds and 20 random bits, so they sort as text. `CallError.requestId` in front ends. `console.debug`, `warn` and `error` give their levels, `log` and `console.log` info. A worker that names another level gets error. Server lines have levels too: failures of handlers are errors, limits that were hit are warnings. Text looks like `warn: [01KCQ6Z8P3V2D] orders.create: careful`, JSON like `{"time":"2026-12-18T09:30:00.250Z","level":"warn","request":"01KCQ6Z8P3V2D","endpoint":"orders.create","message":"careful"}`. A wrong `LOG_FORMAT` or `LOG_LEVEL` stops the start. Tests made with `script-server test` do not see the ID, so that they can compare errors.
2. **Telemetry.** `telemetry.db` with requests and lines, the writer that drops instead of waiting, retention, and `my-app logs`. *Built:* only with `DATA_DIR`, since that is where it goes. Rows for endpoints, our own pages and files that fail; none for health checks, other host names and files that work, which step 3 counts. The columns for waiting and memory are there, and step 3 fills them. Up to 100,000 entries or 64 MB wait for the writer, which writes up to 2,000 at once, and does not wait for the disk. Lines are cut at 16 kB. Old entries are deleted at the start and every minute, and the file shrinks with them. A file from a newer server is not used, and the app starts without it. `my-app logs` takes `--request`, `--endpoint`, `--errors`, `--since`, `--limit` and `--json`, and says how many entries were dropped.
3. **Metrics.** Summaries per minute, time spent waiting for workers and writes, worker memory, and `my-app stats`. The benchmark measures the cost against the commit before. *Built:* each request row has the time it waited for a worker, the time its database writes took, waiting included, and the bytes of the worker's heap when the call ended. The writer adds requests up per minute, kind and name, and stores the sums every 5 seconds: calls, errors (500 or more), refused (400 to 499), limits that were hit, a histogram of times in steps of 9%, waits, and the most memory. Files are counted together, and so are pages that are not there. Summaries are kept 90 days, or longer if `TELEMETRY_DAYS` is. `my-app stats` shows them, `--since 1h` by default, and `--json`. The benchmark on a Mac, twice, against `1b67872`: calls that keep their runtime 89% and 88% of the old speed, rows read 95% and 92%, everything else 95% to 100%. Inside the limits, and those calls run at 84,000 a second.
4. **Audit trail.** `audit.db`, entries for the operator's commands and users' own changes, and `my-app audit`. *Built:* an entry is stored before its action, and then marked done, or failed if the action changed nothing; one that is neither was cut off. Without the entry, nothing happens. Entries name the operator as the system user and its uid, such as `rob (uid 501)`, and users by their ID. Someone invited without an account yet is named by a hash of the address, which `--user` finds too; it hides the address from a glance, not from someone who guesses it. Recorded: `users` changes, `settings`, `snapshot create` and `restore`, and migrations at the start, but not in `dev` and its tests; users' password changes, links they use, tokens, passkeys and linked accounts added or removed. Sessions that end are not recorded. `my-app audit` takes `--user`, `--since`, `--limit` and `--json`, and shows addresses of users who still have an account. Entries older than `AUDIT_DAYS` (730) are deleted at the start and every day. The server fails to start if it cannot open `audit.db`.

## Done when

- A failing request in the example app can be traced from its ID to the TypeScript line that failed.
- A load test shows the cost of logging, and it is acceptable against the phase 05 benchmarks.
- Retention is tested with a full telemetry database.
- A restore leaves the audit trail and telemetry as they were.
