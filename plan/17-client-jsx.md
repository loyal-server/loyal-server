# 17: Built-in Preact

> **Design approved 2026-12-20.**

**Goal:** pages are written in JSX with [Preact](https://preactjs.com) and its signals, which come with loyal-server, so that people and coding agents have one clear way to build a client without npm.

It comes before the next release (the owner, 2026-12-20). It replaces the note [client JSX and signals](later/client-jsx.md), which proposed a runtime of our own.

## Why Preact and not our own

- **Code written as for React behaves as expected.** In a runtime that runs a component once, `{open.value ? <Menu /> : null}` would pass `check` and then never change. Coding agents write React's way.
- **Its edge cases are found already,** such as the order of updates, cleanup, and focus in a list that reorders.
- **It keeps this project a server** and not a UI framework (decision 8).

The owner chose it on 2026-12-20.

## What was tried

With the packages from npm in a new project, built and checked as it is today:

| Page | Script | gzip | brotli |
|---|---|---|---|
| Uses `call` only, as new projects do now | 1.1 kB | 0.7 kB | 0.5 kB |
| With Preact, hooks and signals | 22.8 kB | 9.0 kB | 8.2 kB |

Preact 11.3.0, `@preact/signals` 2.12.0 and `@preact/signals-core` 1.15.0, all MIT and without install scripts. `check` passed.

## Main choices

1. **The usual names:** `preact`, `preact/hooks`, `@preact/signals` and `@preact/signals-core`, with `"jsxImportSource": "preact"`. The code is ordinary Preact, and what is written about Preact applies.
2. **A project's own copy wins.** A package in its `node_modules` is used instead of the built-in one.
3. **Additive.** New projects and the example set `jsxImportSource` in their own `client/tsconfig.json`. The shared `client.json` does not, so an app that uses React without saying so builds as before.
4. **One version with each release of loyal-server,** named in the reference. A new major version of Preact is a breaking change of loyal-server.
5. **`check` warns of `dangerouslySetInnerHTML`,** which makes HTML from text. It does not stop it: the pages' security policy still refuses injected scripts.
6. **A page that imports none of it gets none of it.**

## Approach

- The packages' files are kept in the repository, as the dashboard's built client is, with a command that fetches a version and checks its hash, and a test that they are the ones that are named. Their licenses go into the release's notices.
- The build gives them for those names, as it does `loyal-server/client`, when the project has none.
- `check` and editors need their types. They are written into `.loyal-server/` with the other types, and `client.json` points the names there, without hiding a project's own copy. This is the part not tried yet, so it comes first.
- A front end with a build of its own is not covered: it installs what it uses.

## Steps

1. **Built in.** The files, the fetch command, the build and the types. A project with no `node_modules` builds and checks a page that uses all four names. *Built:* `preact/fetch.sh` fetches the three packages and refuses another hash than npm's; the files are in `preact/files`, out of the packages' `dist/` folders, with a list of their hashes that a test compares. The build gives them for six import names when the project has nothing installed, and uses the project's `preact` for them where it has one, so that a page has one copy. Their types are written to `.loyal-server/packages/`, and `client.json` gets `paths` to them only for what is missing. Preact's own deprecations are not warned of. Tried with a new project without `node_modules`: `check` passed and caught a misspelled attribute, and signals and hooks updated the page in Chrome, built and under `dev`.
2. **Use it.** The example app as `main.tsx`, the project that `new` makes, `docs/client.md`, what agents are told, the warning of choice 5, the reference, the notices and a decision in [00-decisions.md](00-decisions.md). *Built:* the example app's page is `main.tsx` with signals, and new projects have a `main.tsx` with a hook, the `jsxImportSource` and an `AGENTS.md` for coding agents, of which there was none. `docs/client.md` names the versions, and a test compares them with the fetch script's. `check` warns of `dangerouslySetInnerHTML` outside comments. The licenses are added to the release's notices. This is decision 82. In headless Chrome, the example listed prices, signed in, placed an order, showed a refusal and signed out, without errors.

## Done when

- A new project with JSX builds, passes `check` and works in `dev`, with nothing installed by npm.
- `check` fails for a wrong property on `<input>`, and warns of `dangerouslySetInnerHTML`.
- A project with Preact of its own, and one with React, build as before.
- The example app, built and in `dev`, lists prices, signs in and out, and places orders, seen in a browser.
- A page that uses only `call` is no larger than before.
- The docs tests that follow the quick start pass.
