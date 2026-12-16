# After v1: Tauri client

**Goal:** build the same front end as a desktop app that talks to a deployed server.

## Scope

- `script-server build --client` produces a Tauri app containing the front-end assets.
- The server address is chosen per release, with an option to switch for staging builds.
- Sign-in, session storage and sign-out.
- A check that warns or blocks when the app is too old for the server.

## Admin write access for agents

The Tauri app is the only place an agent can get admin write access. The server's admin MCP stays read-only.

Points to settle:
- How the server knows a write came from the Tauri app. A token alone can be copied out of the app, so consider a key held in the device's secure hardware and registered by an admin.
- Whether every write needs confirmation in the app. Suggest yes, using [agent approvals](agent-approvals.md).
- Whether this is a separate admin app. Suggest yes, so that apps shipped to customers contain no admin features.

## Approach

- Desktop first. Mobile later, since store review and signing are separate work.
- Unlike server builds, Tauri builds need a Rust toolchain and platform tools. Make this a clearly optional feature, and provide a CI template so developers can avoid a local setup.
- Sign in through the system browser and return a token to the app. Cookies, OAuth and passkeys all depend on the site's real domain, which the app's webview does not have.
- Store the token in the operating system's credential store.
- Expose no native Tauri commands to the front end by default.
- Installed apps update on the user's schedule, so endpoint changes must stay compatible with older clients for a stated period.

## Done when

- The example app runs on macOS, Windows and Linux against a remote server, with every shipped sign-in method.
- An outdated client gets a clear message instead of a broken screen.
