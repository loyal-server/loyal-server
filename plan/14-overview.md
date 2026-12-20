# 14: Overview

> **Design approved 2026-12-20.**

**Goal:** an admin sees at a glance whether the server is well, and how that changed over time.

It is the second item of [admin site changes](later/admin-polish.md), after the [theme](13-theme.md). [Alerts and editable dashboards](later/admin-polish.md) come after it, and build on its numbers.

## Scope

- **Attention:** a list at the top of what needs an admin, or a line that says nothing does.
- **Charts** of the last hour, day, week or 30 days: calls, errors and refusals, and how long calls took.
- **Busiest, slowest and most failing** endpoints in that time, each linking to its logs.
- The facts that the page shows today, below.

Not in scope: rules that an admin writes, messages sent anywhere, arranging the page, and measuring the machine (processor and free disk).

## What exists today

- `telemetry.db` has, for each minute, kind and name: calls, errors, refused, limits hit, a histogram of times, waits, writes and memory. It is kept for 90 days.
- `Reader::summaries` adds them up for each name over a time, not over time.
- The Overview shows facts and the last hour's four totals. Known security problems of the runtime are shown first.
- The dashboard has no charts and no library for them, and its policy allows only its own scripts.

## Main choices

1. **Charts are our own SVG,** a few hundred lines at most. A library would be a dependency in a page that holds admin rights.
2. **Every chart has its numbers as a table too,** hidden until asked for, so that it can be read without seeing it.
3. **Times in buckets:** a minute for an hour, 15 minutes for a day, 2 hours for a week, 6 hours for 30 days. That is 120 points at most.
4. **What needs attention is a fixed list**, not rules:
   - a known security problem of the runtime;
   - entries that could not be recorded in the last hour;
   - errors in more than 5% of the last hour's calls, with at least 20 calls;
   - limits hit in the last hour.
5. **Only metrics that are stored already.** No new table, and nothing changes in the data folder.
6. **Every admin role sees it,** as now.

## Approach

`/api/overview` gets `since` (`1h`, `24h`, `7d` or `30d`), and adds:

- `series`: for each bucket its start, calls, errors, refused, p50 and p95. Times are of endpoints only, since files would hide them. Histograms of a bucket are added before percentiles are taken.
- `top`: up to five endpoints each by calls, p95 and errors.
- `attention`: the items of choice 4, each with a kind, a number and where to look.

The page keeps the chosen time in its address, as Logs and Metrics do, and loads again every minute while it is visible.

The charts use the theme's accent, and the fixed problem color for errors. Errors are also told apart by a pattern, not by color alone.

## Steps

1. **Numbers.** The series and top endpoints in the data crate, and `/api/overview` with `since` and `attention`. *Built:* one pass over the minutes makes both the steps and the sums for each name. The answer has `charts`, with `series`, `stepMs` and `top`, and `attention`. Without telemetry there are no `charts`, and `attention` names security problems only. The last step is the running one, so it holds less than the others. A test with 30 days of five endpoints answers in under 0.4 s, in a debug build.
2. **The page.** The attention list, the charts with their tables, the top lists, and reloading. *Built:* attention first, then the last hour, the charts for the chosen time, the top lists and the server's facts. Calls are columns in the accent; errors and refusals are stacked, with colors checked for color blindness and a pattern on errors; times are two lines. Each chart can be read with the arrow keys or the pointer, and has a table below. The page reads again each minute, but not while it is hidden, pointed at or in focus, and keeps opened tables open. `check.mjs` also checks the page with its tables open and for 30 days, and fails if charts draw nothing, which axe-core does not notice: they did at first, and a screenshot showed it.
3. **Checks and docs.** `check.mjs` on the Overview with traffic and without, and [operating](../docs/operating.md). *Built:* the checks came with step 2, on a page with a little traffic; the page without telemetry is not among them, since the server records from its start. The guide describes the page.

## Done when

- After calls to the example app, some failing, the Overview shows them in the chart and the lists, and the attention list names the errors.
- A server without telemetry shows the page with nothing recorded, and no error.
- A test with 30 days of minutes answers within 500 ms.
- axe-core finds nothing on the Overview, light and dark, and every value of a chart can be read in its table.
