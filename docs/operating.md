# Operating

What whoever runs an app needs: its settings, its dashboard and commands,
upgrades and going back, and security updates. `my-app` here is the app's
program, which `build` made. [Deploying](deploying.md) says how to install it.

## Settings

The server reads these from its environment. The app's own values, which
`env` in its `app.config.ts` declares, come from there too. `my-app check`
says what is missing or wrong, and changes nothing.

| | |
|---|---|
| `DATA_DIR` | The folder for the app's data. Apps with migrations or users need it |
| `PUBLIC_URL` | The address people use, such as `https://my-app.example`. Without it, only this computer can use the app. Passkeys, agents, email links and other sign-in providers use it |
| `TRUSTED_PROXIES` | Proxies on other computers whose `X-Forwarded-For` counts, such as `10.0.0.5` or `172.16.0.0/12`. Those on this computer always do |
| `SMTP_URL`, `MAIL_FROM` | For email, such as `smtps://user:password@mail.example` and `My app <shop@my-app.example>`. `smtp://` must switch to TLS, except on this computer. Apps where anyone can sign up need them |
| `ENVIRONMENT_NAME` | Such as `staging`, which the dashboard shows on every screen |
| `ADMIN_ADDRESS` | Where the dashboard listens: `127.0.0.1:3001` if not set, or `off` |
| `ADMIN_URL` | The dashboard's `https` address, for offering it to other computers on purpose |
| `SNAPSHOTS` | `off` stops [snapshots](data.md#snapshots), for those with backups of their own |
| `UPDATE_CHECK` | `off` stops [looking for security problems](#security-updates) |
| `LOG_FORMAT` | `json`, or `text` for people. JSON if the log is not a terminal |
| `LOG_LEVEL` | `debug`, `info`, `warn` or `error`. `info` if not set |
| `TELEMETRY_DAYS`, `TELEMETRY_MB` | How long and how much of the requests and log lines to keep: 14 days and 1024 MB if not set |
| `AUDIT_DAYS` | How long to keep the audit trail: 730 days if not set |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, and the like | For [other sign-in providers](users.md#signing-up-and-in) |

Apps cannot declare values with these names.

`serve` also takes options: `--host` and `--port`, `--workers`, the number of
processes for the app's code, one per processor up to 8 if not set,
`--calls-per-worker`, 16 if not set, and on Linux `--worker-memory`, the most
memory in MB that one worker may use.

## The dashboard

The dashboard listens on its own port, 3001, on the server's computer only.
Reach it through SSH, as [Deploying](deploying.md#the-dashboard) says. The
first time it starts, the server logs a code, which makes whoever enters it
the first admin, with a passkey. `my-app admin invite` prints a code for
another admin, or for one who needs another passkey. Admins are owners,
admins or viewers: viewers only look, and only owners manage admins.

| Screen | |
|---|---|
| Overview | [What needs attention, and charts over time](#the-overview) |
| Endpoints | Each endpoint, a form to call it, and charts of its calls, errors and times |
| Data | In tabs: tables and their rows, a query, the migrations that ran, and snapshots |
| Users | Users, invitations, roles, and disabling or deleting accounts |
| Agents | The switches that turn agents off, and every user's agents |
| Logs | Requests and log lines, by endpoint, status and time |
| Metrics | Calls, errors and times over time |
| Alerts | [Rules over the numbers, and what fired](#alerts) |
| Theme | [Colors and logo](#colors-and-logo) |
| Audit trail | Who changed what: the operator, users, admins |
| Admins | Admins and their roles, for owners |
| Settings | The app's settings and features, and which of its [metrics](endpoints.md#metrics) are KPIs, the funnel and the currency |

Every table can be sorted by a click on a heading. One with more than five
rows can also be searched, filtered by column, paged and shown in the whole
window. Table rows, logs and the audit
trail are searched on the server, through all of them; a search that takes more
than 5 seconds stops and says so.

The Query tab of Data has a small SQL editor. It colors the query and offers
names of tables and columns as you type: Tab or Enter takes one, and Ctrl with
Space asks. Ctrl or ⌘ with Enter runs the query. The last 10 are kept in your
browser until you sign out, with whatever values they have in them.

## The overview

First is a card of the app: its name and environment, its
[screenshots](#screenshots-of-the-app), and a link to its code, if
`app.config.ts` names it with `repository`. The name opens the app in a new tab
as the visitor's system has it, and each picture opens it in light or dark, for
that visit. An app that does not [load the theme script](#colors-and-logo)
opens as it always does. In the last hour, page views are the app's pages that
browsers loaded; an app that changes views without loading a page counts once.
Then comes what needs you, if anything
does:

- the runtime has a known [security problem](#security-updates);
- one of your [alerts](#alerts) is firing;
- entries could not be recorded in the last hour, since the server was too busy
  or the disk full;
- more than 5% of the last hour's calls failed, of at least 20 calls;
- calls hit a limit in the last hour.

The server sends nothing anywhere: someone has to look. Below are the last hour's totals,
and charts of calls, of errors and refused calls, and of how long endpoints
took, over an hour, a day, a week or 30 days. Point at a chart, or use the arrow
keys on it, to read a time; each also has its numbers in a table. Then come the
busiest, slowest and most failing endpoints of that time, with links to their
logs, and last the version and age of the runtime and what the server holds.

After the last hour's totals come the users and agents that were active
recently: users whose session was used in about the last hour, with their
browser, and agents that called in the last hour, with their user. A session's
use is written down once an hour, so the list can reach back two. Each shows 20
at most, and how many there are. The admin MCP gets neither list.

For an app with [metrics](endpoints.md#metrics), the ones chosen as KPIs on the
Settings screen are with the last hour's totals, for this clock hour and the one
before. Below the charts are the funnel, a chart of each KPI, and its totals by
label, such as by product. Metrics are stored by the hour, so for "1 hour" these
show a day. The funnel compares how often each step happened, and follows
nobody from one to the next.

The page reads the numbers again each minute, but not while you point at it or
have something on it in focus. That does not count as using the dashboard.

## Alerts

A rule says what is not normal for your app, such as an error share above 5%
in 5 minutes. It looks at all endpoints or one, over the last 5 minutes, 15
minutes or hour, and fires above or below a number:

| Metric | Over that time |
|---|---|
| Error share | Errors in percent of calls |
| Errors, calls, refused calls, limits hit | How many |
| Response time | The 95th percentile |

Only calls of endpoints count, not files or the server's own pages. A share or
a time needs at least 20 calls, and otherwise the rule stays as it is. "Calls
below 1" notices an app that nobody reaches.

The server checks the rules once a minute, also while nobody has the dashboard
open, so an alert is at most about two minutes late. After a start, a rule
waits until the server has been up for its whole time. A firing alert is on
the Alerts screen and the Overview, and each new one writes a warning to the
log, starting with `alert:`. To be told elsewhere, watch the log for that.

There are no rules at first, and there can be 50. What fired is kept for 90
days. Both are in `alerts.db`, which snapshots leave out, so a restore does not
change them. Each environment has its own.

## Screenshots of the app

`loyal-server screenshot`, run in the project, takes pictures of the landing
page in light and in dark, and writes `screenshots/light.png` and
`screenshots/dark.png`. Commit them: the next build puts them into the program,
for the dashboard. It needs Chrome or Chromium on your computer, which
`CHROME` can name.

It runs the app as `dev` does, with the seed and a new database, so the
pictures show what a visitor sees who is not signed in. `--url
https://staging.my-app.example` takes them of a running site instead, with its
theme. A later change of the app or its theme shows after taking them again.

## Colors and logo

The dashboard's Theme screen chooses colors, for light and for dark, three
sizes, and a logo: a PNG, JPEG or WebP of at most 200 kB. Changes show without a restart, in
the dashboard, on the sign-in pages, and on the app's pages that opt in. Each
person picks light or dark, or follows their device, separately in the
dashboard and in the app.

Besides accent, text on accent, background, text, panel and line, there are
colors for card background, card text, header background and the odd and even
rows of tables. Tables use the card colors. Until chosen, the card and header
follow the background, card text follows text, and the rows follow the card.

The sizes are percentages. Text (75 to 150) sets the size of the page's text,
which everything in `rem` and `em` follows. Paddings and margins (50 to 200)
apply on top. An app's CSS takes part by using `rem` or `em`, not setting a
font size on `:root`, and multiplying by the two factors:

```css
.card {
  color: var(--theme-card-text);
  background: var(--theme-card);
  padding: calc(1rem * var(--theme-padding, 1));
  margin-block: calc(1rem * var(--theme-margin, 1));
}
```

The other variables are `--theme-header`, `--theme-row-odd` and
`--theme-row-even`.

Each environment has its own theme. To move it, download it on the screen and
choose that file in the other dashboard, or use the program:

```sh
my-app theme export > theme.json   # with DATA_DIR of staging
my-app theme import theme.json     # with DATA_DIR of production
my-app theme reset
```

The theme is stored with the settings, so restoring a snapshot brings back the
theme of then.

A page of the app opts in by linking both in its `<head>`, as new projects do.
The script has no `defer` or `type="module"`, so that a choice of dark applies
before the page is drawn:

```html
<link rel="stylesheet" href="/_app/theme.css">
<script src="/_app/theme.js"></script>
```

The colors are `--theme-accent`, `--theme-on-accent` (text on the accent),
`--theme-background`, `--theme-text`, `--theme-panel` and `--theme-line`. The
logo is at `/_app/logo`, which answers 404 while there is none. `setTheme` of
`loyal-server/client` makes the choice of light or dark.

## Commands

The app's program has commands for everything the dashboard does, which also
work while the app runs. Run them as the user that runs the app, with its
`DATA_DIR` and its other environment values. For a systemd service, the unit
that `my-app systemd` prints says how.

```sh
my-app check                 # the environment and the data folder
my-app logs --errors --since 1h
my-app logs --request 1MA7DZN1VVTAM
my-app stats --since 24h
my-app audit --user sam@example.com
my-app users
my-app settings set banner "Closed on Monday"
my-app settings set newCheckout 20%
my-app snapshot create
my-app admin invite
my-app verify                # that no file of the app is damaged
```

The [program's reference](reference/program.md) has all of them. With `--json`,
`logs`, `stats` and `audit` print one JSON object per line, for other
programs.

## Upgrades

1. Run the new version's `check` while the old one still runs. It lists the
   new migrations, and says whether the old version will still work after
   them.
2. Stop the old version and start the new one. It makes a snapshot, runs the
   migrations, and then takes requests.

The app is down between the two. A long migration makes that longer, so try
the new version on staging first, with as much data as production has.

If a migration fails, nothing has changed, the new version stops, and the old
one can start again.

## Going back

| Migrations since the old version | Going back |
|---|---|
| None, or all marked `-- rollback: safe` | Stop the new version and start the old one. Nothing is lost |
| Any not marked | The old version refuses to start, and names the snapshot to restore |

```sh
my-app snapshot restore before-1.5.0
```

A refusal to start exits with code 78, as does any other that only a change
fixes, such as a missing value. The systemd unit does not start it again by
itself: after the restore, `sudo systemctl start` it.

A restore loses everything written since the snapshot, so the command says
how much and asks first. It keeps the data it replaces as another snapshot.
It signs everyone out and ends all API tokens and agents.

A new version of loyal-server can change the server's own database too.
`check` says so, and versions built with an older loyal-server then work only
after a restore.

## Security updates

A security fix in loyal-server or in V8 reaches an app only when it is built
again with the new version, and deployed. Each release publishes a list of known
problems, with the versions that have them and the one that fixes them.

- `loyal-server check` and `build` warn when the version you use has one.
- The server reads the list when it starts and then daily, logs a warning,
  and the dashboard's overview shows the problem and what fixes it.

Reading the list is a `GET` of one file from GitHub, and sends nothing about
the app or its users. `UPDATE_CHECK=off` stops it. See
[SECURITY.md](../SECURITY.md) for reporting problems.
