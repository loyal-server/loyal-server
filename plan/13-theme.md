# 13: Theme

> **Design approved 2026-12-20.**

**Goal:** whoever runs an app can give it their colors and logo in the dashboard, without building it again. Each person picks system, light or dark.

It is the first item of [admin site changes](later/admin-polish.md), and additive: an app that changes nothing looks and works as before.

## Scope

- A **Theme** screen in the dashboard: light colors, dark colors and a logo, with a preview and a reset.
- One theme for each instance, used by the dashboard, the server's sign-in and consent pages, and app pages that opt in.
- A choice of system, light or dark, in the dashboard and in the app, each saved in its own browser storage.

Not in scope: fonts, corner radius, spacing, favicons, a separate logo for dark, and themes per role or user.

## What exists today

- The sign-in pages have inline styles from `crates/runtime/src/auth/page.css`, with `--accent`, `--on-accent`, `--background`, `--text` and `--problem`. The app's `auth.css` comes after it.
- The dashboard's `style.css` has its own variables, and follows the system for light and dark.
- Settings are in `system.db`. The server looks for changes twice a second, so a change needs no restart.
- The dashboard's API takes JSON of at most 16 kB. It has no uploads.
- Paths under `/_app/` are the server's.

## Main choices

1. **Six colors, each for light and dark:** accent, text on accent, background, text, panel and line. Problem and production colors are fixed, so that a theme cannot hide an error or make production look like staging.
2. **A color is `#rrggbb` and nothing else.** The values are written into CSS, so nothing that could end a rule gets in.
3. **Low contrast warns, and does not block.** The screen shows each pair's ratio, and says which are below 4.5:1. The colors are the owner's choice.
4. **The theme is in `system.db`,** like settings. A restore puts back the theme of the snapshot.
5. **It moves between environments by itself,** not inside the settings file, where an app's setting could have the same name: `my-app theme export`, `import` and `reset`, and the same on the screen.
6. **The logo is PNG, JPEG or WebP, at most 200 kB.** The server checks the first bytes, not the name or the type that was sent. SVG is refused, since it can hold scripts. This is an upload by an admin; app uploads stay out (decision 50).
7. **App pages opt in** with a stylesheet and a script. Nothing is added to an app's HTML by the server. New projects from `init` and the example app include them.
8. **The app's own CSS wins.** `auth.css` still comes last. Text and what it is on move together: if `auth.css` sets `--accent` or `--on-accent`, the server's pages take neither from the theme, and the same for `--background` and `--text`. Otherwise the app's accent could get the theme's text on it, and be unreadable.
9. **`admin` and `owner` change the theme, `viewer` sees it.** Every change is in the audit trail, and asks for confirmation in production.

## Approach

### What the app's listener serves

| Path | What |
|---|---|
| `/_app/theme.css` | The six colors as `--theme-accent`, `--theme-on-accent`, `--theme-background`, `--theme-text`, `--theme-panel` and `--theme-line`, each with `light-dark()`, and `color-scheme` for the choice |
| `/_app/theme.js` | A few lines that read the saved choice and set `data-theme` on `<html>` |
| `/_app/logo` | The logo, or 404 |

All three need no sign-in, have an ETag, and are checked again on each load. `dev` serves them too.

An app links them in `<head>`, the script without `defer` or `type="module"`, so that it runs before the page is drawn:

```html
<link rel="stylesheet" href="/_app/theme.css">
<script src="/_app/theme.js"></script>
```

The `--theme-` prefix keeps the names away from an app's own. `light-dark()` needs a browser from 2024 or later; the sign-in pages use it already.

### Client module

`loyal-server/client` gets `getTheme()` and `setTheme("system" | "light" | "dark")`. The choice is in `localStorage`, and `system` removes it. The types, and so the reference, gain the two functions. The example app gets a selector.

### Sign-in and consent pages

The order becomes defaults, theme, `auth.css`: `--accent: var(--theme-accent, #1d5fd1)` and so on. With no saved theme, they look as today. The logo goes above the app's name. They load `theme.js`, so they follow the choice made in the app, which is on the same origin. They have no selector of their own.

### Dashboard

The admin listener serves its own copy of the three, so that it never depends on the app's listener. Its variables take the theme's colors, with today's as defaults. The header gets the logo and a light/dark selector. After saving, the screen loads the stylesheet again, so the change shows at once; other open pages get it on their next load.

The logo is sent as base64 in JSON, on one path with a larger body limit.

Without a data folder there is nowhere to save: everything has its defaults, and the screen says so.

## Steps

Each ends with something that runs:

1. **Stored and served.** The theme in `system.db`, its checks, `my-app theme`, and the three paths, also in `dev`. *Built:* a `theme` table in `system.db`, as a new step of the server's own database, so an older version does not read the data folder afterwards, as with every such step. A revision number lets the server notice a change without reading the logo each time sessions change. `my-app theme export`, `import` and `reset`, with `import` and `reset` in the audit trail. `/_app/theme.css` always has all six colors, with defaults for those not chosen; a stored value that is not right is left out, with a warning. Tested with the real program: a change shows without a restart, a wrong one changes nothing, and reading the theme makes no database. `dev` serves the three paths too, tried with the example app.
2. **The server's pages.** Sign-in and consent use the theme and logo. *Built:* every page of the server gets the chosen accent, text on accent, background and text, the logo, and `theme.js`. Panel and line are not used there, since the pages have no panels, and a light line would leave inputs hard to see. Without a theme, the pages' colors are as before. Tested with the real program on the sign-in page, and looked at in headless Chrome, light and dark, with the example app, whose `auth.css` sets the accent: that showed the need for the pairs of choice 8.
3. **The dashboard.** The Theme screen, the preview, the contrast warnings, the logo upload, the selector, and `check.mjs` extended to the new screen. *Built:* the Theme screen after Settings, with a light and dark color for each of the six, each with a way back to its default; a preview, the contrast of five pairs in each, the logo, save, reset, download and import. The dashboard's listener serves the three theme paths as stored at that moment, before sign-in too. `/api/theme` reads for every role; `/api/theme/set` and `/api/theme/reset` change, for admins and owners, with confirmation in production and in the audit trail; only `set` takes up to 300 kB. The policy now allows `data:` images, for the preview of a logo. The dashboard's colors come from the theme, the quiet one is mixed from text and background, and problem colors stay fixed. The header has the logo and the choice of appearance. `check.mjs` finds nothing on any screen; saving a color and a logo, and dark across a reload, were tried in headless Chrome.
4. **The app.** `getTheme` and `setTheme`, the `init` template, the example app, and the docs: users, operating, the reference and the stability policy's list. *Built:* the two functions, in the types and so the reference. New projects link the theme and use its colors. The example app does too, has a selector, and its `auth.css` no longer sets a color. It shows no logo, since an image would fail to load while there is none. The docs are in [operating](../docs/operating.md#colors-and-logo), with users and the stability policy, and decisions 80 and 81 are added. In headless Chrome, the example showed the chosen colors, and a choice of dark survived a reload and reached the sign-in page.

## Done when

- A color and a logo saved in the dashboard show in the dashboard at once, and on the sign-in page and the example app at their next load, without a restart.
- A choice of dark survives a reload with no flash of light, and the dashboard's choice does not change the app's.
- An app with no saved theme and its own `auth.css` looks as before.
- Tests refuse a color that is not `#rrggbb`, an SVG named `.png`, a logo that is too large, and a change by a `viewer`.
- A theme exported from staging and imported in production gives the same stylesheet and logo.
- axe-core finds nothing on the Theme screen with the default colors.
- The decisions that hold are added to [00-decisions.md](00-decisions.md), with the next free numbers.

## Added 2026-12-20: more colors, and sizes

Colors for card background, card text, header background and the odd and even rows of tables, each for light and dark; tables use the card colors. A color that is not chosen follows another, so an earlier theme looks as before. Three sizes: text, paddings and margins (decision 84). This replaces "spacing" under what is not in scope, and the six of choice 1.
