# loyal-server

Write a site and its endpoints in TypeScript, and get one program that serves
them: with a database, users, an admin dashboard, and an MCP server so that
your users can connect AI agents. The program needs nothing else on the
server, not even Node.

```ts
// endpoints/orders.list.ts
import { defineEndpoint, schema, sql } from "loyal-server";

export default defineEndpoint({
  name: "orders.list",
  description: "List your orders, the newest first.",
  method: "GET",
  path: "/api/orders",
  access: "user",
  db: { read: ["orders"] },
  output: schema.array(schema.object({ id: schema.int(), total: schema.int() })),
  scope: "orders:read",
  mcp: { expose: true, readOnly: true },
  async handler({ user, db }) {
    return await db.all(sql`SELECT id, total FROM orders WHERE user_id = ${user.id}`);
  },
});
```

```sh
loyal-server dev      # on your computer, updated on every save
loyal-server test
loyal-server build --target linux-x64
# then, on the server:
DATA_DIR=/var/lib/my-app ./my-app-1.0.0-linux-x64 serve
```

It is loyal to whoever runs it and to their users. App code runs in a
sandbox: each endpoint reaches only the tables it declares, and the app only
the hosts it lists, so that a bad npm package cannot reach the rest. Input and output are checked against their schemas,
both ways. Sign-in pages, sessions, passwords, passkeys, API tokens and the
OAuth server for agents are the server's, not the app's. The
[threat model](docs/threat-model.md) says what that protects, and what not.

## Docs

- [Quick start](docs/quick-start.md): from nothing to a running program.
- Guides: [endpoints](docs/endpoints.md), [pages](docs/client.md), [data](docs/data.md),
  [users](docs/users.md), [agents](docs/agents.md),
  [testing](docs/testing.md), [deploying](docs/deploying.md) and
  [operating](docs/operating.md).
- Reference: the [module](docs/reference/module.md), the
  [CLI](docs/reference/cli.md), and the [app's program](docs/reference/program.md).
- [What is not supported](docs/not-supported.md), and
  [what stays stable](docs/stability.md).
- [Security](SECURITY.md) and the [threat model](docs/threat-model.md).

The [example app](examples/orders) has users, agents, settings, migrations and
tests.

## Building it yourself

With the Rust version that `rust-toolchain.toml` names:

```sh
cargo build --workspace
cargo test --workspace
```

The CLI then finds its runtimes next to it, in `target/debug`. Releases are
built by [release/make.sh](release/make.sh), from a tag.

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your choice.
Contributions are accepted under the same terms.
