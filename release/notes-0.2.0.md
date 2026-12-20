Written for: people who run apps built with loyal-server, and the people who write them. Paste above the commit list in the release draft.

## loyal-server 0.2.0

The admin dashboard grows up, apps can count their own numbers, and pages are written in Preact.

### The dashboard

- **Overview.** Charts of calls, errors and times; a list of what needs attention; the top endpoints; who is active; and the app's card with its screenshots, a link to its code and page views. Opening a screenshot opens the app in light or dark.
- **KPIs and a funnel.** Choose them in Settings, with a currency. They come from the app, so any app has its own.
- **Alerts.** Rules over the metrics, checked once a minute, with their own screen. Alerts are in `alerts.db`, which snapshots leave out.
- **Theme.** Colors for light and dark (accent, background, text, cards, headers, table rows), text, padding and margin sizes, and a logo (PNG, JPEG or WebP, 200 kB at most). It applies to the dashboard, the server's sign-in pages and, with `/_app/theme.css`, to your own pages. `theme export` and `theme import` move it between servers.
- **Tables and SQL.** Every table can be searched, filtered, sorted and paged on the server, for rows, logs and the audit trail. The Data screen has tabs, and a small SQL editor with history.
- **Cards and menu.** The dashboard is laid out in cards, and the endpoint screens show their calls over time. The Agents screen is called "Agents" again.

### For app authors

- **`track(name, value, labels)`** in endpoints, and `from: "page"` metrics for pages. Declare each metric under `metrics` in `app.config.ts`; what is not declared is not stored. Labels are only those declared with `by`, and values that look like an address are stored as `other`. See [endpoints](../docs/endpoints.md#metrics).
- **Preact and signals are built in**, so pages are written in JSX with no install. The example and `loyal-server new` use `main.tsx`, and new projects have an `AGENTS.md`. `check` warns about `dangerouslySetInnerHTML`.
- **`loyal-server screenshot`** takes the pictures for the app's card. The `repository` key in `app.config.ts` links to the code.

### Security

- Reviewed everything since 0.1.0. Two fixes: `track` values are limited to ±10¹² a call so a sum cannot overflow, and label sets waiting to be stored are capped at 5,000.
- The dashboard's own background reloads no longer keep an admin signed in.

### Upgrading and going back

- Run the new version's `check` first. It says that the server's own database will change.
- Starting 0.2.0 on 0.1.0's data makes a snapshot first, adds the theme to `system.db`, and does not change `admin.db`.
- To go back to 0.1.0, run `snapshot restore` with the snapshot that starts with `before-`. The old version refuses to start on the changed data and names it. Anything saved since is lost, and the data replaced is kept as another snapshot. This was tried from 0.1.0 and back.
- Apps built with 0.1.0 need that restore before they run again.
