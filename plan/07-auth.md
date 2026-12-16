# 07: Auth

**Goal:** built-in user management that app developers do not need to write or secure themselves.

## Build order

Each step is usable on its own, so later ones can move out of v1 if needed.

1. Users, roles, permissions and server-side sessions.
2. Email + password, with verification and reset.
3. Scoped API tokens.
4. OAuth/OIDC sign-in.
5. Passkeys.

## Scope

- Enforcing each endpoint's `access` rule before its handler runs.
- Creating the first admin through a one-time setup code printed at startup. No default password.
- Session listing and revocation, sign-in rate limits, and account linking across sign-in methods.
- Default sign-in pages that an app can restyle or replace.

## Approach

- Passwords are hashed with Argon2 in Rust, off the request threads. JS never sees hashes.
- Sessions use secure, HTTP-only cookies. Tokens are stored hashed and shown once.
- Model every request as a user plus the thing acting for them (browser session, API token or agent), with its own scopes. Phase 10 depends on this and it is hard to add later.
- Admin users are a separate role set from app users, and admin sign-in requires a passkey or second factor once step 5 exists.
- Verification and reset need outgoing email, so this phase adds an SMTP setting. Dev mode prints emails to the terminal.
- Link an OAuth account to an existing user only when the provider confirms the email is verified.
- Passkeys are tied to a domain, so they do not move between staging and production. Every account needs another way to recover access.

## Done when

- The example app supports every sign-in method that ships.
- Tests cover session fixation, CSRF, token scope and account-linking attacks.
- **Milestone 2:** the example app has data, migrations and signed-in users.
