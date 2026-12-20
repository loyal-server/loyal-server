# Quick start

From nothing to one program that serves an app: a page, an endpoint, a
database and tests. It takes about ten minutes.

You need macOS on Apple silicon; for now, the CLI is released for it only. Nothing else: no
Node, no database, no Docker. Packages from npm need `npm`, as usual, but the
app below has none.

## Install

Download the release for your system from the
[releases page](https://github.com/loyal-server/loyal-server/releases), check it, and put its
folder on your `PATH`.

On a Mac, for now, the only way is to download it with `curl`, as below. The
release is not notarized by Apple, so macOS blocks a copy downloaded in a
browser, but not one downloaded with `curl`. For version 0.1.0 on a Mac:

<!-- not run: there is no published release yet -->
```sh
curl -LO https://github.com/loyal-server/loyal-server/releases/download/v0.1.0/loyal-server-0.1.0-macos-arm64.tar.gz
curl -LO https://github.com/loyal-server/loyal-server/releases/download/v0.1.0/SHA256SUMS
shasum -a 256 --check --ignore-missing SHA256SUMS
tar -xzf loyal-server-0.1.0-macos-arm64.tar.gz
export PATH="$PWD/loyal-server-0.1.0-macos-arm64:$PATH"
```

The folder has three
programs: `loyal-server`, which you use, and the two runtimes that it needs.
Keep them together. `export` lasts until the terminal closes: to keep it, add
that line to your shell's profile, such as `~/.zshrc`, with the folder's full
path. To check:

<!-- run -->
```sh
loyal-server --version
```

<!-- output -->
```text
loyal-server …
```

## Make an app

<!-- run -->
```sh
loyal-server new hello
cd hello
```

<!-- output -->
```text
Created hello. Next:
```

The folder `hello` has:

| | |
|---|---|
| `app.config.ts` | The app's name and version, and later its users, settings and more |
| `endpoints/greet.ts` | An endpoint, which the page calls |
| `client/` | [The page](client.md): HTML, CSS and TypeScript, with Preact |
| `AGENTS.md` | What coding agents should know of the project |
| `tests/greet.test.ts` | Tests of the endpoint |
| `.loyal-server/` | Types for your editor. `dev`, `check` and `build` keep them up to date |
| `Dockerfile` | For [deploying with Docker](deploying.md#docker) |

## Run it

<!-- in tests: "loyal-server dev" becomes "loyal-server dev --port 3000 --admin-port 3001" -->
<!-- in tests: "* serve" becomes "* serve --port 3000" -->
<!-- in tests: "DATA_DIR=" becomes "ADMIN_ADDRESS=127.0.0.1:3001 DATA_DIR=" -->
<!-- in tests: free ports for 3000 and 3001 -->

<!-- run in the background, until "started: ready in" -->
```sh
loyal-server dev
```

<!-- output -->
```text
hello 0.1.0
  POST   /api/greet
  http://localhost:3000

Admin  http://localhost:3001 (no sign-in in development)

started: ready in … ms
```

The first time, `dev` downloads the TypeScript compiler, which takes a moment.

Open <http://localhost:3000> and greet someone. The page calls the endpoint
with `call("greet", { name })`, with types: your editor knows what `greet`
takes and returns. Any program can call it too. In another terminal:

<!-- run -->
```sh
curl -sS -X POST localhost:3000/api/greet -H 'content-type: application/json' -d '{"name": "Ada"}'
```

<!-- output -->
```text
{"text":"Hello, Ada!"}
```

The endpoint says what it takes, so the server refuses anything else before
your code runs:

<!-- run -->
```sh
curl -sS -X POST localhost:3000/api/greet -H 'content-type: application/json' -d '{"name": 5}'
```

<!-- output -->
```text
{"error":{"code":"invalid_input",…"problems":[{"path":"name","message":"must be text"}]…
```

<http://localhost:3001> is the admin dashboard, with the log of every request.

## Keep data

Let the app count how often it greeted each name. A migration makes the table:

<!-- run -->
```sh
loyal-server migration add_greetings
```

That added a file to `migrations/`, named with the time, such as
`20261219151850_add_greetings.sql`. Write into it:

<!-- file migrations/*_add_greetings.sql -->
```sql
CREATE TABLE greetings (
  name TEXT PRIMARY KEY,
  times INTEGER NOT NULL
) STRICT;
```

<!-- wait for "add_greetings.sql: ready in" -->

`dev` saw it and ran it. Now change `endpoints/greet.ts` to:

<!-- file endpoints/greet.ts -->
```ts
import { defineEndpoint, schema, sql } from "loyal-server";

export default defineEndpoint({
  name: "greet",
  description: "Says hello, and how often it greeted this name.",
  path: "/api/greet",
  access: "public",
  db: { write: ["greetings"] },
  input: schema.object({
    name: schema.string().max(100).default("").describe("Who to greet"),
  }),
  output: schema.object({ text: schema.string(), times: schema.int() }),
  async handler({ input, db }) {
    const name = input.name.trim() || "stranger";
    const row = await db.first<{ times: number }>(
      sql`INSERT INTO greetings (name, times) VALUES (${name}, 1)
          ON CONFLICT (name) DO UPDATE SET times = times + 1
          RETURNING times`,
    );
    return { text: `Hello, ${name}!`, times: row!.times };
  },
});
```

<!-- wait for "greet.ts: ready in" -->

An endpoint names the tables it uses under `db`, and can use no others. Values
in `sql` are sent apart from the text of the query, so a name cannot change
what the query does. Try it:

<!-- run -->
```sh
curl -sS -X POST localhost:3000/api/greet -H 'content-type: application/json' -d '{"name": "Ada"}'
```

<!-- output -->
```text
{"text":"Hello, Ada!","times":1}
```

And again:

<!-- run -->
```sh
curl -sS -X POST localhost:3000/api/greet -H 'content-type: application/json' -d '{"name": "Ada"}'
```

<!-- output -->
```text
{"text":"Hello, Ada!","times":2}
```

## Test it

The tests in `tests/` call endpoints as the page does, each file with a fresh
database. Change `tests/greet.test.ts` to:

<!-- file tests/greet.test.ts -->
```ts
import { expect, test } from "loyal-server/test";

test("greets by name", async ({ app }) => {
  const { output } = await app.call("greet", { name: " Sam " });
  expect(output).toEqual({ text: "Hello, Sam!", times: 1 });
});

test("counts", async ({ app }) => {
  await app.call("greet");
  const { output } = await app.call("greet");
  expect(output?.times).toBe(2);
});
```

<!-- run -->
```sh
loyal-server test
```

<!-- output -->
```text
tests/greet.test.ts
  ok    greets by name
  ok    counts
2 passed
```

`loyal-server check` looks for mistakes without running anything: types, the
config, endpoints and packages.

## Build it

Stop `dev` with Ctrl-C, and build:

<!-- stop -->

<!-- run -->
```sh
loyal-server build
```

<!-- output -->
```text
hello 0.1.0
  POST   /api/greet
./dist/hello-0.1.0-…
```

That one file is the whole app: the server, the page, the endpoints and the
migrations. It needs nothing else on the computer that runs it. Its data goes
into a folder that `DATA_DIR` names:

<!-- run in the background, until "First admin" -->
```sh
DATA_DIR="$PWD/data" ./dist/hello-0.1.0-* serve
```

<!-- output -->
```text
hello 0.1.0  http://127.0.0.1:3000
Only this computer can use the app. For others, set PUBLIC_URL, such as https://my-app.example
Admin  http://localhost:3001 …
First admin  open the dashboard and enter the code … (valid 1 hour)
```

This is how it runs in production, with a database of its own:

<!-- run -->
```sh
curl -sS -X POST localhost:3000/api/greet -H 'content-type: application/json' -d '{"name": "Ada"}'
```

<!-- output -->
```text
{"text":"Hello, Ada!","times":1}
```

<!-- stop -->

The dashboard of a finished app has sign-in: open it and enter the code to
become its first admin, with a passkey.

## Next

- [Endpoints](endpoints.md): input, output, errors, limits and the page.
- [Data](data.md): migrations, queries, transactions and snapshots.
- [Users](users.md): sign-in, roles and API tokens.
- [Agents](agents.md): let users connect AI agents to your app.
- [Testing](testing.md).
- [Deploying](deploying.md) to a Linux x64 server, with systemd or Docker.
- [Operating](operating.md): settings, the dashboard, upgrades and rollbacks.
