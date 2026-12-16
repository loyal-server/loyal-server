# 03: Build toolchain

**Goal:** one CLI that turns a project into a running dev server or a finished executable.

## Scope

- `new`, `dev`, `build`, `test` and `check` commands.
- TypeScript and JSX compilation, and bundling for two targets: browser client and server endpoints.
- npm packages bundled at build time.
- Attaching the bundle to a prebuilt runtime for a chosen platform.
- Dev server: file watching, endpoint reload, browser refresh, errors shown in terminal and browser.

## Approach

- Evaluate [Rolldown](https://crates.io/crates/rolldown) as the bundler. It is Rust-based, so the CLI needs no Node install. Check for dependency conflicts with `deno_core` first (risk 1).
- Bundlers strip types without checking them, so `check` runs the TypeScript compiler separately. Decide how it is supplied without requiring Node.
- A server bundle that imports a Node built-in or native addon fails, naming the package and the import chain.
- Dev and production use the same runtime and limits, so sandbox errors show up during development.
- The V8 snapshot is created when the runtime is built, in its own process. V8 aborts if one process both builds a snapshot and runs without one.
- A runtime release is a stripped binary and its V8 snapshot, one pair per platform. Each snapshot works only with the build it came from.
- Attaching uses `libsui`, as tested in spike E. The CLI refuses apps over 2 GB and runtimes that already have an app.
- Startup checks the hash of the app's index, and each file on first use.
- The executable records the app version, runtime version and a content hash.

## Done when

- A sample project builds to one executable that runs on a clean machine with nothing else installed.
- Editing an endpoint or client file shows up in the browser without a manual restart.
- An npm package that needs `fs` fails the build with a readable message.
- CI runs the test suite on every supported platform.
