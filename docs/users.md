# Users

With `roles` and `signIn` in `app.config.ts`, the app has users. The server
has their pages: signing up and in, choosing a password, and an account page
for passkeys, linked accounts, sessions, API tokens and agents.

```ts
import { defineApp } from "loyal-server";

export default defineApp({
  name: "shop",
  version: "1.0.0",
  roles: ["customer", "staff"],
  signIn: {
    signUp: "open",
    password: true,
    passkeys: true,
    google: true,
    tokens: true,
  },
  scopes: {
    "orders:read": { access: "read", description: "See your orders" },
  },
});
```

## Roles

Each user has one role. New users get the first. An endpoint's `access` lists
the roles that may call it, or is `"user"` for everyone who is signed in, so
the list is the permission. See [Endpoints](endpoints.md#who-may-call-it).

`user` in a handler has the `id`, `email` and `role` of who called. Store the
`id` in your tables: it never changes.

## Signing up and in

`signUp` is required:

- `"open"` lets everyone with an email address make an account. That needs
  email: the app does not start without `SMTP_URL` and `MAIL_FROM`.
- `"invited"` lets in only those whom the operator invites, with
  `my-app users invite sam@example.com`. It works without email: the command
  prints the link, to pass on.

An account exists only once its address is proven, by a link in an email or
an invitation. Links work once, for 1 hour, and invitations for 7 days.

| | |
|---|---|
| `password: true` | An address and a password of at least 12 characters. Common ones are refused |
| `passkeys: true` | Users add them on their account page, and then sign in with their device. They belong to the host of `PUBLIC_URL`, which needs HTTPS |
| `google: true` | With a Google account. The operator sets `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` |
| `github: true` | With a GitHub account, and `GITHUB_CLIENT_ID` and `GITHUB_CLIENT_SECRET` |
| `providers` | Others with OpenID Connect, such as `{ acme: { name: "Acme", issuer: "https://login.acme.example" } }`, with `ACME_CLIENT_ID` and `ACME_CLIENT_SECRET` |

`my-app check` shows the address to give each provider for its sign-in to
come back to, such as `https://shop.example/auth/with/google/back`. An account of a provider is recognized by the provider's own ID
for it, never by its address. If it has the address of an existing user, they
must first sign in as they did before, and link it on their account page.

Sessions end after 30 days without use, and after 90 days in any case. After
5 wrong passwords in 15 minutes, a client waits before trying that account
again. Email remains the way back in for the owner.

## In the page

```ts
import { getUser, signIn, signOut } from "loyal-server/client";

const user = await getUser(); // or null
if (!user) signIn(); // to the server's page, and back
```

The pages are at `/auth/sign-in` and `/auth/account`. They have the
[colors and logo](operating.md#colors-and-logo) that the dashboard chooses. A
file `auth.css` in the project changes their colors, fonts and logo too, and
wins over the dashboard: if it sets `--accent` or `--on-accent`, the pages take
neither color from the theme, and the same for `--background` and `--text`.
They cannot be replaced, so that no script of the front end sees passwords.

## API tokens

With `tokens: true`, users make tokens on their account page, for programs
that act for them: with a name, some of the app's `scopes`, and an end date of
at most a year. A token is shown once.

```sh
curl -H "Authorization: Bearer $TOKEN" https://shop.example/api/orders
```

A token reaches only endpoints with a `scope`, and only with that scope. With
a scope that is only for reading, it can change nothing. A missing scope gets
403 `missing_scope`.

## For the operator

```sh
my-app users                                  # everyone, with their agents
my-app users invite sam@example.com --role staff
my-app users role sam@example.com customer
my-app users sign-out sam@example.com
my-app users disable sam@example.com          # ends sessions, tokens and agents
my-app users enable sam@example.com
my-app users link sam@example.com             # to choose a new password
my-app users delete sam@example.com
```

These work while the app runs, and count from the next request. The dashboard
does the same on its Users screen. `delete` removes the account, but not the
rows of your tables that are about the user.

## In development and tests

`dev` has one user for each role, such as `customer@dev.test`, and its
sign-in page signs in as one with a click. Their IDs are fixed, such as
`dev-customer`, so that `seed.ts` can give them data. Email is printed in the
terminal instead of being sent.

In tests, `app.as("staff")` calls as a user with that role, and
`app.withToken("customer", ["orders:read"])` with a token. See
[Testing](testing.md).
