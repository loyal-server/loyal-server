# 07: Auth

> **Design approved 2026-12-16.**

**Goal:** built-in user management that app developers do not need to write or secure themselves.

## What was tried

On a Mac, 2026-12-16:

| Question | Result |
|---|---|
| What does checking a password cost? | 13 ms and 19 MB of memory with Argon2id at the settings that OWASP suggests |
| What does it cost to look up the session and user on every request? | 3 µs with 500,000 sessions. So nothing has to be cached, and ending a session applies to the next request |
| Can passkeys work without OpenSSL, which would make the executable harder to run everywhere? | Yes. `webauthn-rs` no longer needs it |
| Can email be sent with the TLS code that we already have? | Yes, with `lettre` |
| Can the safest kind of cookie be used on `localhost`? | Not in Safari, and Chrome refuses its name there. So `localhost` gets a plainer one |

The last row comes from WebKit's and the HTTP working group's bug reports, not from a test of ours.

## Main choices

1. **An account exists only once its email address is proven.** Signing up means typing an address, opening the link in the email, and choosing a password. Invitations and forgotten passwords use the same link. So nobody can prepare an account with someone else's address.
2. **Every user has exactly one role**, from a list in `app.config.ts`. Endpoints list the roles that may call them. There are no separate permissions: the endpoint's list is the permission. Several roles for each user can be added later.
3. **The developer must say whether strangers can sign up**: `signUp: "open"` or `"invited"`. There is no default, since guessing wrong either way is bad.
4. **Sign-in pages belong to the server.** An app can change their colors, font and logo with a CSS file, but cannot replace them in v1. This is stricter than the earlier plan. Otherwise every npm package in the front end would see passwords, and phase 10 needs a consent page that apps cannot weaken.
5. **Accounts of other providers are never linked silently.** If a Google account has the same address as an existing user, they must first sign in the way they did before. Google itself says that it cannot vouch for every address it reports.
6. **API tokens always have scopes and an end date**, and reach only endpoints that name a scope. A token cannot do everything its user can.
7. **Admin accounts move to phase 09.** There is no dashboard to sign in to yet. Until then, the operator manages users with `my-app users`.

## Details

### In the app

```ts
// app.config.ts
roles: ["customer", "staff"],      // New users get the first one
signIn: {
  signUp: "open",                  // Or "invited"
  password: true,
  passkeys: true,
  google: true,
  tokens: true,
},
```

```ts
// endpoints/orders.list.ts
access: ["customer", "staff"],     // Or "public", or "user" for every role
scope: "orders:read",              // For tokens and agents
mcp: { expose: true, readOnly: true },
async handler({ user, db }) {
  return db.all(sql`SELECT id, total FROM orders WHERE user_id = ${user.id}`);
},
```

- `user` has `id`, `email` and `role`. With `access: "public"` it can be `null`, and the types say so. `via` is `"browser"`, `"token"` or, from phase 10, `"agent"`.
- The server checks `access` before a worker gets the call. Without sign-in the answer is 401 `sign_in_required`, and with the wrong role 403 `not_allowed`.
- `scope` belongs to the endpoint itself and not to `mcp`, since tokens use it too.
- IDs are random text and never used again. Apps store them in their own tables. A foreign key to users is not possible, because they are in `system.db`.
- **The server protects endpoints, not static files.** Anyone can load the front end, so it must not contain secrets.
- The front end gets `getUser()`, `signIn()` and `signOut()` from `script-server/client`. `signIn()` goes to the server's page and comes back.

### Every request has a user and a way

Code in the server never passes on only a user. It passes on the user together with what acts for them: a browser session, a token, or in phase 10 an agent, each with its own scopes. A token or agent can do at most what its user can do at that moment.

### Sessions

- The cookie holds a random value. The database has only its hash.
- With HTTPS the cookie is `__Host-session`, `Secure`, `HttpOnly` and `SameSite=Lax`. On `localhost` it lacks `Secure`, and its name contains the app's, because all ports share their cookies.
- Every sign-in makes a new session, so one planted in the browser beforehand is worth nothing.
- A session ends after 30 days without use, and after 90 days in any case.
- Changing the password ends all other sessions. The user is asked whether tokens should end too.
- A request that changes something and has a session cookie must come from the app's own pages. Until now, a request that did not say where it came from was accepted. With a cookie it is refused.

### Email and passwords

- `SMTP_URL` and `MAIL_FROM` set up email. An app with open sign-up does not start without them, except in `dev`, where mail is printed to the terminal.
- An app with `signUp: "invited"` works without email: `my-app users invite` prints the link, and the operator passes it on.
- Links work once, for 1 hour, and invitations for 7 days. Opening one only shows a form, because mail filters open links too.
- Signing up with an address that has an account gives the same answer as any other. The email then says that there is an account.
- A password has at least 12 characters, with no rules about which ones. Common ones, and those that contain the address or the app's name, are refused. NIST asks for 15 if there is no second factor, which we think would lead to more forgotten passwords.
- Hashing runs on its own threads, at most one for every two processors, so that a flood of sign-ins cannot stop the app.
- After 5 wrong passwords in 15 minutes, that client has to wait for that account, and gets one more try every 3 minutes. One client has 100 an hour for all accounts together.
- After 100 an hour from all clients, passwords mostly stop working for that account while the guessing goes on. The owner can still use a link by email, so nobody can lock them out. Without email, they need a link from the operator.
- These counts are in memory, and start again with the server.

### API tokens

- Users make them on their account page: a name, scopes, and an end date of at most a year, 90 days if not changed. The token is shown once, and the database has only its hash.
- They are sent as `Authorization: Bearer ...`. Such a request ignores cookies.
- A missing scope gives 403 `missing_scope` with its name.

### Other providers

- Google, GitHub, and any provider that supports OpenID Connect, such as one Microsoft Entra organization.
- The developer names them, and the operator sets values such as `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET`.
- An account is recognized by the provider's own ID for it, never by its email address.
- A new user whose address the provider does not vouch for has to confirm it by email first.

### Passkeys

- They are added on the account page, and can then be used instead of the password.
- They belong to the domain in `PUBLIC_URL`. Those from staging do not work in production, and changing the domain makes all of them useless. Email remains the way back in.

### Account page

`/auth/account` shows the password, passkeys, linked accounts, sessions and tokens, and can end or remove each. Adding a way to sign in, or making a token, asks for the password again if the last sign-in was more than 10 minutes ago. Users without one confirm in the way they signed in.

### For the operator

```
$ my-app users
$ my-app users invite sam@a.example --role staff
$ my-app users role sam@a.example customer
$ my-app users sign-out sam@a.example
$ my-app users disable sam@a.example
$ my-app users delete sam@a.example
```

- All of them also work while the server runs, and apply to the next request.
- `delete` removes the account. Rows in the app's own tables stay, because the server does not know which belong to the user. The docs must say so.

### Feature gates

`my-app settings set newCheckout` also takes a role, such as `staff`, or a share of users, such as `20%`. The same users stay in the share when it grows. Visitors who are not signed in count as outside of both.

### Development and tests

- `dev` has one user for each role, such as `customer@dev.test`, and its sign-in page signs in as one with a click. This exists only in the development runtime.
- `app.as("staff").call(...)` calls as a user with that role, and `app.as("customer", "sam")` as one of several with the same role, and `app.withToken("customer", ["orders:read"]).call(...)` with a token. `app.call` is a visitor.
- The IDs of these users are fixed, such as `dev-customer`, so `seed.ts` can give them data.

### Snapshots and upgrades

- Restoring a snapshot ends all sessions and tokens before the data is put in place.
- Passwords, roles, and disabled or deleted accounts go back to that time too. The command says so before it asks.
- `system.db` gets new tables, so a new server version changes it at startup, after a snapshot. An older server version then refuses to start, and names the snapshot.

## What remains risky

- **Scripts in the app's own pages.** They run at the same address as the sign-in pages. A bad package in the front end cannot read the cookie, but can act for the user while the page is open, and could show a false sign-in form. The strict browser rules from phase 05 and asking for the password again limit this. Only a separate address for sign-in would end it.
- **Escaped app code.** A worker process handles calls of many users, one after another. Code that has broken out of V8 can see the data of calls that follow, until the worker is replaced.
- **Email is the master key.** Whoever reads a user's mail can get into the account, as with nearly every website.

## Steps

Each ends with something that runs:

1. **Users, roles and sessions.** `access`, `user`, `my-app users` with links to sign in, users in `dev`, and `app.as` in tests. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - `my-app users invite` prints a link for 7 days, and `users link` one for 1 hour. Until step 2 adds passwords, these were the only ways in.
   - `check` and `dev` show who may call each endpoint.
   - A user whose role this version of the app does not have gets no rights, and counts as a visitor for public endpoints. `my-app users` points them out.
   - A new format of `system.db` is made at startup, after a snapshot. `my-app check` announces it. Commands of the new version refuse to work with users before that.
   - The use of a session is noted at most once an hour, since every write costs something.
2. **Email and passwords**, with sign-up, reset, limits, and the sign-in and account pages. *Built 2026-12-16. Tested on macOS and Linux arm64, with a small mail server of our own. Not tried with a real mail provider.*
   - An app with `roles` must also have `signIn`. `password: true` is its only way to sign in so far.
   - The same link and page serve for signing up, invitations and forgotten passwords. Using one ends all other links and sessions of that user. `my-app users link` prints one too.
   - Asking for a link never ends another, or strangers could cancel invitations. Each address gets at most 3 an hour, and each client can ask for 10.
   - `smtps://` uses TLS from the start. `smtp://` must switch to it, except on the same computer. There is no way to turn encryption off, so a mail relay without it on another machine cannot be used.
   - `my-app check` connects to the mail server and signs in, but sends nothing.
   - Letters wait only in memory, with 3 tries in about half a minute. Those on their way when the server stops are lost, and people have to ask again.
   - `auth.css` in the project's folder changes how the server's pages look, such as `:root { --accent: #0f766e; }`. It becomes part of each page, and can have 100 kB.
   - The list of common passwords is a short one of our own, made of words, names, years and rows of keys. A check against lists of stolen passwords would need a large file or another service.
3. **Feature gates** by role or share of users. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - A feature is `on`, `off`, on for one role, or on for a share from `1%` to `100%`. It cannot be on for a role and a share at once.
   - Which users are in a share follows from their ID and the feature's name. So each feature goes to other users first, and nothing has to be stored.
   - If a new version of the app no longer has the role, the feature is off, and `my-app check` says so.
   - In tests: `app.set({ newCheckout: "staff" })`.
4. **API tokens** with scopes. *Built 2026-12-16. Tested on macOS and Linux arm64.*
   - `signIn` needs `tokens: true`, and the config needs `scopes`. If a later version of the app leaves it out, all tokens stop working.
   - `mcp: { expose: true, scope: ... }` is now `scope: ...` next to `mcp`. The old form is refused, with a hint.
   - An endpoint whose scope is only for reading cannot have `db.write`, whether or not agents can use it.
   - An endpoint without a scope refuses tokens, even if it is public. A token that is not valid is refused everywhere, and never falls back to a cookie.
   - Tokens end after 7, 30, 90 or 365 days. They look like `orders_` and 43 random characters, so lost ones can be found and recognized.
   - Users see only scopes that could do something with their role. One user can have 50 tokens.
   - Tokens never reach `/auth/`, so a stolen one cannot make others or change the account.
   - Changing or resetting the password asks whether tokens should end too. `my-app users disable` always ends them, and `users sign-out` does with `--tokens`.
   - `db.write` is the only change that a scope for reading rules out. What an endpoint does on other servers with `fetch` is up to the developer.
5. **Other providers**: Google, GitHub, and OpenID Connect. *Built 2026-12-17. Tested on macOS with a small provider of our own, also in Chrome. Not tried with Google or GitHub themselves.*
   - `signIn: { google: true, github: true, providers: { acme: { name: "Acme", issuer: "https://login.acme.example" } } }`. `password` can be left out if there is a provider. A provider on this computer or in a private network needs `private: true`, and can then use `http://`.
   - The operator sets `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET`, and so on. With a `PUBLIC_URL`, the app does not start without them. Otherwise, and in `dev`, the log says so and the app has no button for that provider. `my-app check` shows the address that each provider must know, such as `https://shop.example/auth/with/google/back`.
   - The browser keeps what is needed to finish, in a cookie for 10 minutes. `state`, `nonce` and the PKCE verifier are derived from it, so the server stores nothing, and a sign-in only finishes in the browser that started it.
   - The ID token comes straight from the provider over TLS, so its signature is not checked, as the standard allows. Issuer, audience, end and nonce are.
   - Users are recognized by the provider's issuer and its ID for the account. Each user can link one account of each provider.
   - Google vouches for Gmail addresses and those of organizations that it manages, GitHub for a primary confirmed address, and other providers if they say `email_verified`. Otherwise the person gets a link by email first, and continues with the provider on its page.
   - If the address belongs to a user already, the page says to sign in as before and add the provider on the account page. Adding needs a sign-in in the last 10 minutes. The last way in cannot be removed.
   - Choosing a new password can also remove all linked accounts, in case somebody else added one.
   - Pages of other sites cannot start adding an account or using a link: adding needs a value from the account page, and a link needs the browser to say that it comes from our page.
   - Open sign-up needs email in production only with passwords, passkeys, or providers other than Google and GitHub. New users of the last two start with a link by email.
   - Each client can come back from providers 30 times in 10 minutes, and 100 sign-ins can wait for providers at once.
   - The example app has `google: true` and `github: true`.
   - Scripts in the app's pages could start a sign-in with Google or GitHub on their own, which asks the person to choose an account. Generic providers are not asked to do that, since not all support it.
6. **Passkeys.** *Built 2026-12-18. Tested on macOS, also in Chrome with its virtual authenticator. Not tried with Safari, Firefox, phones or security keys.*
   - `signIn: { passkeys: true }`. Users add them on the account page, after a sign-in in the last 10 minutes, and then use "Sign in with a passkey" without typing an address.
   - Our own code checks them, with `aws-lc-rs`, instead of `webauthn-rs`. That library would add about 150 crates and a second set of crypto code, mostly for attestation, which we do not ask for.
   - Keys can be ES256, Ed25519 or RSA of at least 2048 bits. The device must check who uses it, such as with a fingerprint or a PIN.
   - Each challenge works once, for 5 minutes, and stays in memory. A restart ends those that wait.
   - The browser must name the app's own address as the page. Passkeys belong to the host of `PUBLIC_URL`, which needs HTTPS, or to `localhost` while trying an app.
   - A count that does not go up means a copied passkey, and is refused, unless the device always says 0, as most do.
   - Each user can have 20. The last way in cannot be removed. Choosing a new password can also remove all passkeys.
   - The sign-in page needs a script for this, served by the server itself. Without it, the button stays hidden.
   - The example app has `passkeys: true`.

If v1 takes too long, step 6 goes first, then step 5. Nothing depends on them.

## Moved to phase 09

Admin accounts, the code for the first admin, and the second factor for admins.

## Done when

- The example app supports every way to sign in that ships, and each customer sees only their own orders.
- Tests cover planted sessions, requests from other sites, scopes of tokens, guessing passwords, finding out who has an account, and taking over an account by linking.
- Tests confirm that a restore ends all sessions and tokens.
- Signing in with Google and GitHub is tried by hand, behind a real proxy with HTTPS.
- **Milestone 2:** the example app has data, migrations and signed-in users.
