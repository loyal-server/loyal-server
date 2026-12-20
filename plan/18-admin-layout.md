# 18: Dashboard layout and small changes

> **Design approved 2026-12-20.**

**Goal:** each screen is easy to take in, and the small things of [admin site changes, round 2](later/admin-polish-2.md) are done. It is the first of three: [tables and SQL](19-tables-and-sql.md) and [KPIs](20-kpis.md) follow.

## Scope

- **Cards.** Every section of every screen is a card. Cards use the whole width, in as many columns as fit, up to three; a card with a chart or a wide table takes a row when it needs it.
- **Empty sections hide** where they only inform: attention, active recently, top lists, charts without data, what fired. A section with a form stays, since it is how the first thing is made. This replaces "Nothing needs attention" of [14](14-overview.md).
- **Menu:** Overview, Endpoints, Data, Users, Agents, Logs, Metrics, Alerts, Theme, Audit trail, Admins, Settings. "Agents MCP" is "Agents" again, and Settings is last.
- **The app card:** the light picture opens the app in light, the dark one in dark, and the name in the visitor's system setting.
- **Page views** in the last hour, left of requests.
- **One endpoint's screen** gets charts over an hour to 30 days: calls, errors and refusals, and response times.
- **Carrying the theme** to another environment becomes two named steps: download a file here, choose that file there. No text to paste.

## Main choices

1. **A link says light or dark with `?theme=light`, `dark` or `system`.** `theme.js` applies it to that visit and saves nothing, so it does not change a visitor's choice. An app that does not load `theme.js` opens as it always does.
2. **A page view is a page of the app that a browser loaded.** They are counted apart from other files, under their own name in the minute sums, so no total changes and no table does. An app that changes views without loading a page counts once. There are none from before the upgrade.
3. **The charts are those of the Overview,** for one endpoint's minutes.

## Steps

1. **Layout.** Cards, hiding, the menu and the name. `check.mjs` on every screen. *Built:* one function makes a card of each heading and what follows it, on every screen. A card takes a row if it has a table of four columns or more, or a block of code. Charts draw at the width that they have, so their labels stay readable in a narrow card. On the Overview, attention, the last hour, each list of who is active, each chart and each top list are left out when empty, and so is what fired on Alerts; the choice of time stays, to reach another. `check.mjs` finds nothing on any screen; at 1600 pixels there are up to three cards in a row, at 800 one.
2. **Overview and theme.** The card's three links, `theme.js`, page views, and the two steps of the theme. *Built:* the name and each picture link to the app with `?theme=`, which `theme.js` applies and does not save; `getTheme` says what the page shows, so that an app's own selector agrees. A page view is a `GET` of an HTML file of the app that was answered or unchanged, summed under its own name, and shown as "(page views)" in the metrics. The theme is carried by downloading a file and choosing it on the other dashboard; pasting text is gone. Tried in headless Chrome: each link's choice on the example app, and choosing a good and a wrong file.
3. **Endpoint charts.** The series for one endpoint, on its screen. *Built:* `/api/series` gives one endpoint's calls over an hour to 30 days, from the same minute sums. Its screen has the charts of the Overview, with the time in the address and a link to its requests. The charts are shared code now.

## Done when

- At 1600 pixels wide the Overview shows cards side by side, and at 800 in one column.
- On an app without users or agents, neither section is there.
- The dark picture opens the example app dark, and a reload without the link's ending shows the visitor's own choice.
- Loading the example's page raises page views by one and requests as before.
- axe-core finds nothing on any screen.
