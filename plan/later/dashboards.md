# After v1: Editable dashboards, and what is left of the admin site notes

The owner's notes of 2026-12-19 and 2026-12-20 are built: the [theme](../13-theme.md), the [Overview](../14-overview.md), [alerts](../15-alerts.md), the [app card](../16-app-card.md), the [layout](../18-admin-layout.md), [tables and SQL](../19-tables-and-sql.md) and [KPIs](../20-kpis.md). The notes themselves are in git history (`plan/later/admin-polish.md` and `admin-polish-2.md`). This is what is left.

## Dashboards

Postponed (the owner, 2026-12-20).

- A "Dashboards" view for building visuals from the metrics.
- It also edits the "overview" dashboard shown on the Overview page.
- To settle: where alerts are delivered besides the dashboard (webhook, email), and how a fired alert shows on a dashboard.

## The role "customer"

- The Users page shows the role "customer" as "user".
- "Customer" is a role name in [phase 07](../07-auth.md). Decide whether this is a display label only or a stored rename. A stored rename must be handled as a change after 1.0 (decision 14 in [00-decisions.md](../00-decisions.md)).
