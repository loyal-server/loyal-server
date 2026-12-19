# Contributing

Thank you for helping. This page says where to ask, how to build and test, and
what a change needs.

## Where to go

- **A question, or an idea:** [Discussions](https://github.com/loyal-server/loyal-server/discussions).
- **A bug:** an [issue](https://github.com/loyal-server/loyal-server/issues/new/choose), with
  the version and what `check` says. The form asks for both.
- **A security problem:** never in public. [SECURITY.md](SECURITY.md) says
  where.

For a large change, start a discussion first, so that nobody builds something
that cannot be taken.

## Building

You need macOS on Apple silicon, or Linux on x64 or arm64. Rust comes from
[rustup](https://rustup.rs): `rust-toolchain.toml` names the version, and
rustup installs it the first time. Nothing else: the tests download what they
need, such as TypeScript, once.

On Linux, the sandbox tests need a kernel with Landlock, from 5.13 on.

`make` lists the commands. The ones used most:

```sh
make build        # every crate; the CLI finds its runtimes in target/debug
make ci           # what the test workflow runs: formatting, clippy and the tests
make dev-orders   # the example app in examples/orders, updating on every save
```

## Testing

`make ci` must pass, on your system, before a pull request. The workflow runs
it on Linux x64, Linux arm64 and macOS.

Some tests change the system they run on, and run only when asked, on a machine
that may be changed:

| | |
|---|---|
| `LOYAL_SERVER_DOCS_SERVER=1` | The deployment guide's systemd steps, with `sudo`. Linux only |
| `LOYAL_SERVER_DOCS_DOCKER=1` | The deployment guide's Docker steps |

The quick start and the deployment guide are run by `crates/cli/tests/docs.rs`,
block by block. A change to what a command prints must change the guide too.
The reference in `docs/reference/` is made from the code; write it again with:

```sh
LOYAL_SERVER_WRITE_DOCS=1 cargo test -p loyal-server --test docs the_reference_is_current
```

`docs/reference/program.md` is written only on Linux.

Fuzz targets are in `fuzz/`, with a nightly toolchain of their own and
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz): `make fuzz` runs each for
a minute.

## A change

- **Tests.** A fix comes with a test that fails without it.
- **Formatting and clippy,** with warnings as errors: `make ci` checks both.
- **No `unsafe`,** apart from the system calls in `crates/sandbox` and V8's
  allocator in `crates/engine/src/buffers.rs`, which keep it in two places.
- **Docs.** Anything people see, such as a command, an option or a message,
  is in the guides or the reference in the same pull request.
- **Plain words.** Messages and docs say what happened and what to do, in short
  sentences, without jargon.
- **What stays stable.** [docs/stability.md](docs/stability.md) lists what
  apps and operators rely on. A change that breaks it waits for a major
  version, after a deprecation.

## The parts

| | |
|---|---|
| `crates/cli` | `loyal-server`, the command developers use: `new`, `dev`, `test`, `check`, `build` |
| `crates/runtime` | The server in every app's program: HTTP, users, the dashboard, agents |
| `crates/dev-runtime` | The same server for `dev`, which loads each new build |
| `crates/engine` | V8, through `deno_core`, and what app code may call |
| `crates/sandbox` | The worker processes that run app code, and their lockdown |
| `crates/data` | The data folder: SQLite, migrations, snapshots, users, the audit log |
| `crates/build` | Building an app: TypeScript, bundling and the front end |
| `crates/bundle`, `crates/executable` | The app's files, and attaching them to a runtime |
| `crates/updates` | The advisory file, which warns of known problems |
| `examples/orders` | The example app, which uses most of it |
| `release/` | How releases are made |
| `plan/` | Why it is as it is: decisions and their history |

## Licenses

loyal-server is under the [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE)
license, as each user chooses. A contribution comes under the same terms, as
section 5 of the Apache license says, with no agreement to sign.
