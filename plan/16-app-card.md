# 16: The app card and who is active

> **Design approved 2026-12-20.**

**Goal:** the Overview shows which app this is, as its users see it, and who is using it.

It follows the [Overview](14-overview.md), at the owner's request (2026-12-20). Editable dashboards, from [admin site changes](later/admin-polish.md), are postponed.

## Scope

- **An app card** at the top of the Overview: the title and environment, pictures of the landing page in light and dark, and a link to the app's repository. Clicking the card opens the app in a new tab.
- **`loyal-server screenshot`,** which makes the two pictures.
- **Users active recently** and **agents that called recently,** as two lists.

Not in scope: pictures of other pages, taking them on the server, ending sessions from the Overview (the Users and Agents MCP screens do that), and who is online at this moment.

## What exists today

- The server knows its public address. The app's pages refuse to be framed by others, so a live preview is not possible without loosening that.
- The server has no browser.
- `auth.css` is a file of the project that the build puts into the program.
- A session's last use is written at most once an hour.
- Agent access has no lasting connections: each call stands alone. The request log has each call's grant and time.

## Main choices

1. **The pictures are made before building, by a command,** with the Chrome or Chromium of the developer's computer. `CHROME` names it, if it is not in the usual place. They are files of the project, `screenshots/light.png` and `dark.png`, to be committed, and at most 1 MB each.
2. **They show what a visitor sees who is not signed in,** 1280 by 800, at the time they were taken. A theme changed later in the dashboard shows after taking them again and building.
3. **By default the command runs the project as `dev` does,** with its seed, and stops it afterwards. With `--url`, it takes the pictures of a running site instead, such as staging with its theme.
4. **The repository is a new, optional `repository` in `app.config.ts`:** an `https` address. Without it, there is no link.
5. **Without pictures, the card has its title, environment and links.**
6. **Only the dashboard's listener serves the pictures,** to signed-in admins.
7. **Recently means:** for users, a session whose recorded use is within 2 hours, which includes everyone of the last hour; for agents, a call in the last hour. Each list shows 20 at most, and how many there are.
8. **Both lists are for every admin role,** as the Users screen is, and are **not** given to the admin MCP: browser and agent names are text that others choose, which could instruct the operator's agent (decision 67).

## Approach

- The build puts the pictures and the repository's address into the program. Both are additions: an app without them builds as before.
- The card's link is the public address. Without `PUBLIC_URL` it is the app's port on `localhost`, which through an SSH tunnel reaches the app only if that port is forwarded too; the card says so.
- The card is one link with the title as its name, and the repository's link stands beside it, not inside. The pictures follow the admin's choice of light or dark, with both shown side by side and labelled.
- The lists come from a route of their own, `/api/active`, so that the admin MCP cannot reach them by reaching the overview's.

## Steps

1. **The pictures.** `loyal-server screenshot`, after a short try of how headless Chrome is told light or dark and when a page has loaded; the build; the CLI reference and docs. *Built:* headless Chrome is told dark or light with `--blink-settings=preferredColorScheme`, and `--virtual-time-budget` waits for the page's timers and requests. That wait never ended under `dev`, whose reload script keeps a request open, so the command has the development runtime leave it out. The app starts with a new database, so a `dev` that runs is not in the way. Both pictures are written, or neither. The build takes them in if they are there, and refuses one that is not a PNG or is larger than 1 MB. Tested with a script in place of Chrome, and tried with the real one on the example app: the prices had loaded, light and dark.
2. **The card.** `repository` in the config, the address and pictures in the dashboard, and the card. *Built:* `repository` must be an `https` address without a password. `/api/card` gives the address, the repository and which pictures there are, and `/api/card/light.png` and `dark.png` the pictures, all to signed-in admins only. The card is above the attention list, and outside what the page reads again each minute. `check.mjs` checks that it opens in a new tab and that its pictures load; tried with the example app's real pictures.
3. **Who is active.** `/api/active`, the two lists, `check.mjs` and [operating](../docs/operating.md). *Built:* the lists are between the last hour's totals and the charts, and are read again with them. An agent disconnected since its call is listed as such. A test holds that no tool of the admin MCP reads `/api/active`. `check.mjs` signs a user up, connects an agent that calls two tools, and finds both on the Overview.

## Done when

- `loyal-server screenshot` on the example app writes a light and a dark picture that differ, and the built program's Overview shows both.
- Clicking the card opens the app in a new tab. An app without pictures or repository shows a card without them, and no broken image.
- A user who signs in and an agent that calls show in their lists. A test shows that the admin MCP gets neither.
- Without Chrome, the command says what it needs, and nothing else changes.
- axe-core finds nothing on the Overview, light and dark.
