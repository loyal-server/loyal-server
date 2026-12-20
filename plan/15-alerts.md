# 15: Alerts

> **Design approved 2026-12-20.**

**Goal:** an admin says what is not normal for their app, and the dashboard shows when it happens, also if nobody was looking then.

It is the third item of [admin site changes](later/admin-polish.md), after the [Overview](14-overview.md).

## Scope

- An **Alerts** screen: rules, which of them are firing, and when each fired before.
- Firing alerts in the Overview's attention list, and their number beside "Alerts" in the menu.

Not in scope: webhooks, email or anything else sent out (the owner, 2026-12-20: dashboard only for now), rules over the app's data, silencing, and carrying rules between environments.

## What exists today

- `telemetry.db` has sums for each minute and endpoint, kept for 90 days.
- The Overview's attention list is fixed. Its rule for errors, over 5% of the last hour, lets a short spike pass.
- Nothing in the server looks at the numbers by itself.

## Main choices

1. **A rule is:** a name, a metric, all endpoints or one, a time window, "above" or "below", and a number.

   | Metric | Over the window |
   |---|---|
   | Calls | how many |
   | Errors, refused, limits hit | how many |
   | Error share | errors in percent of calls |
   | Response time | the 95th percentile |

   Windows are 5 minutes, 15 minutes and 1 hour. "Calls below 1" notices an app that nobody reaches.
2. **Shares and times need enough calls.** Below 20 calls in the window, they neither fire nor clear.
3. **The server checks the rules once a minute,** over whole minutes. So an alert is at most about two minutes late, and fires also when no dashboard is open.
4. **An alert is one firing:** from when the rule first matches until it first does not. It keeps the highest value, or the lowest for "below". History is kept for 90 days.
5. **Rules and history are in `alerts.db`,** a file of their own, outside snapshots. A restore must not bring back old rules or erase what fired. They were planned for `admin.db` (changed while building step 1): a server refuses a file from a newer version, and no snapshot holds `admin.db`, so going back to 0.1.0 would have failed. An older server ignores `alerts.db`.
6. **No rules to start with.** The fixed attention list stays, and firing alerts are added to it.
7. **`viewer` sees, `admin` and `owner` change rules.** Changes are in the audit trail, and ask for confirmation in production. Firings are not audit entries, since nobody did them.
8. **At most 50 rules.**

## Approach

A thread of the server reads the rules and the sums, and writes what starts and ends firing. After a restart it goes on with what was firing. While the server is down nothing is checked, and it does not look back. A rule for an endpoint that the app no longer has is shown as such, and does not fire.

Each new firing also writes a warning to the server's log, so that whoever collects logs can act on it without the server sending anything.

`/api/alerts` lists rules and history, and adds, changes, removes and pauses rules. A change to a rule ends what it was firing.

## Steps

1. **Rules and checking.** The tables, the thread and its log line, tested with sums put in by the test. *Built:* `alert_rules` and `alerts` in `alerts.db`, which is made with the first rule, and a thread that checks them 10 seconds into each minute. Two additions to the choices: a rule waits until the server has been up for its whole window, or "calls below 1" would fire at each start; and "all endpoints" means calls of endpoints, without files and the server's own pages. `dev` checks the rules too, without knowing which endpoints are gone, since its app changes while it runs. Tests put sums in and check at chosen times. With the real program, "calls below 1 in 5 minutes" fired 6 minutes after the start, and wrote its warning to the log.
2. **The API and the screen.** The list, the form, pause, history, the menu's number and the attention list. *Built:* `/api/alerts` with `add`, `change` and `remove`, in the audit trail, and the Alerts screen after Settings. The menu's number is read with each screen change, and from the Overview's reloads, not on a timer of its own. Building it showed that the Overview's reload every minute counted as use, so that an unattended page stayed signed in; what a page reads by itself no longer does.
3. **Checks and docs.** `check.mjs` with a rule that fires, and [operating](../docs/operating.md). *Built:* `check.mjs` writes a rule in the form, sets it firing in `alerts.db`, and checks the screen, the menu's number and the Overview. The guide has a section on alerts. A rule that fires from real failing calls has been seen with "calls below 1" only; the other metrics are tested with sums put in.

## Done when

- A rule "error share above 5% in 5 minutes" on the example app fires within two minutes of failing calls, shows on the Overview, and clears after they stop.
- It fires also while no dashboard is open, and a restart of the server does not start a second alert.
- Tests cover too few calls, a removed endpoint, a changed rule, and a change by a `viewer`.
- axe-core finds nothing on the screen, light and dark.
