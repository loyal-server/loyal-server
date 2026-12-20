# After v1: Admin site changes (theme, dashboards, alerts)

**Goal:** small changes to the admin site noted by the owner on 2026-12-19, so they are not forgotten. Each is a proposal until planned.

## Theme (Branding)

Planned in [13-theme.md](../13-theme.md).

- A "Theme" page with a light and a dark theme.
- Saving a theme updates the admin site live and updates the configuration the client app runtime reads.
- The end user picks system, light or dark in the client app. The choice is saved in the browser's local storage. The admin site does the same, separately.
- The admin can change theme colors and upload a logo.

## Overview page

Planned in [14-overview.md](../14-overview.md).

- Add more metrics, charts, diagrams and alerts to show overall system health.
- The overview becomes a dashboard that can be edited (see Dashboards).

## Alerts

Planned in [15-alerts.md](../15-alerts.md).

- New "Alerts" page. An alert is a saved rule over a metric and fires when the rule matches.
- To settle: where alerts are delivered (dashboard only, webhook, email), and how a fired alert shows on the overview.

## Dashboards

Postponed (the owner, 2026-12-20).

- New "Dashboards" view for building visuals from the metrics.
- It also edits the "overview" dashboard shown on the Overview page.

## Renames

- Agents page becomes "Agents MCP".
- Users page: the role "customer" is shown as "user".

## Points to settle

- "Customer" is a role name in [phase 07](../07-auth.md). Decide whether this is a display label only or a stored rename. A stored rename must be handled as a change after 1.0 (decision 14 in [00-decisions.md](../00-decisions.md)).
- Theme config for the client runtime must be additive, like other follow-ups.
