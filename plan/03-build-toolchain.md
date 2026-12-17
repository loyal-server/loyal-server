# 03: Build toolchain

> **Design approved 2026-12-15.** The bundler has been checked: see [results](../spikes/RESULTS.md#g-bundler-pass).

**Goal:** one CLI that turns a project into a running dev server or a finished executable.

## Scope

- `new`, `dev`, `build`, `test` and `check` commands.
- TypeScript and JSX compilation, and bundling for two targets: browser client and server endpoints.
- npm packages bundled at build time.
- Attaching the bundle to a prebuilt runtime for a chosen platform.
- Dev server: file watching, endpoint reload, browser refresh, errors shown in terminal and browser.

## Design

Two programs, with one file format between them:

```
CLI                                    Runtime
bundles, type checks, watches files    V8, sandbox, HTTP, later SQLite and auth
contains no V8                         one build per platform
        |                                  ^
        +------------ app bundle ----------+
          one file: an index with hashes, then the files
```

`dev` reads the bundle from disk, and `build --target` attaches the same bytes to a runtime.

The CLI never runs app code. When it needs to, it starts a runtime as a separate process.

### Commands

| Command | What it does |
|---|---|
| `new` | Writes the template from [flow 3](01-app-flows.md#3-create-and-develop). Needs no network |
| `dev` | Bundles, starts the development runtime, and repeats on every save |
| `build` | Runs `check`, bundles, then attaches the bundle to the runtime for `--target` |
| `check` | Bundles, checks types, and has the runtime load the app to validate config and endpoints |
| `migration` | Adds a SQL file with the current time in its name (phase 06) |
| `test` | Bundles the tests and runs them in the development runtime |

### Two runtime builds

- **Production**, one per platform. This is what apps ship in.
- **Development**, only for the developer's own machine. It is the same code and limits, plus passwordless sign-in and test helpers. Those features are left out of production builds at compile time.

The development runtime is a program of its own, `script-server-dev-runtime`, built on the same library. A finished app therefore cannot contain its code.

The CLI downloads runtimes and the TypeScript compiler when first needed, and compares them with checksums built into the CLI. After that it works offline.

### On every save

1. Bundle everything again. The largest test took 75 ms.
2. Send the new bundle to the runtime, which loads it in a new worker.
3. If it loads, switch to it and refresh the browser. If not, keep the old version running and show the error in the browser and terminal.
4. Check types in the background, so that type errors never delay a refresh.

A change to the front end alone does not load the server half again. Saving a file without changing it does nothing.

v1 reloads the whole page. Keeping page state during updates can come later.

- The CLI looks at the project's files several times a second, which also works in containers and on shared folders. It skips `node_modules`, `dist`, hidden files and the output folder of a front end's own build.
- Files outside the project are not watched, such as packages linked from elsewhere in a monorepo.
- A front end with its own build command runs that command on every save, which can take seconds. Using the tool's own watch mode can come later.
- `dev` listens on this computer only, and answers only requests for `localhost`. Otherwise any website could reach it through its own domain name.
- A failed call returns the reason to the browser, with file and line. Finished apps only write it to their log.

### Front ends

The built-in build covers TypeScript, JSX and CSS, including CSS modules. That is enough for React, Preact, Lit or no framework, without Node.

Vue, Svelte and Tailwind need compilers that run on Node. These projects name their own build in `app.config.ts`, and we use the files it produces:

```ts
client: { command: "npm run build", output: "client/dist" },
```

The command runs in the project's folder. Everything in the output folder becomes public, except source maps and files whose names start with a dot. It must be inside the project and contain `index.html`. We cannot check this front end for imports of server code.

### Rules for front ends

- `client/index.html` is the start. The scripts, style sheets and images it names are built, and their links replaced.
- Built files go under `/_app/` with a hash in their name, so browsers can keep them forever.
- `client/public/` is copied as it is. It cannot contain paths the server uses itself.
- Front-end code that imports an endpoint or `app.config.ts` fails the build, because it would publish server code. `import type` is fine.

### Rules for endpoint bundles

- A package that needs a Node built-in or native addon fails the build, with its name and the import chain. An installed package with the same name as a built-in, such as `buffer`, is used instead.
- Missing imports are errors.
- Source maps are stored in the bundle for readable errors, and never served to browsers.
- The same source, packages and CLI version give the same bundle.
- The runtime refuses config and endpoint fields it does not know. Ignoring one could mean ignoring a rule the developer relies on.
- `access` is required, so nothing becomes public by accident. Until phase 07 adds users, the only accepted value is `"public"`.

### Type checking

- TypeScript 7's compiler is a native program. The CLI downloads it from the npm registry when first needed and compares it with a checksum built into the CLI.
- Every command writes `.script-server/` into the project. It holds the types of `script-server` and the compiler settings, and git ignores it. The project's own `tsconfig.json` files extend those settings, so editors show the same errors as `check`.
- There are two sets of settings. Front ends have the browser's types. Endpoints and tests have only the language itself, so `document`, `setTimeout` or `fetch` in an endpoint is a type error.
- `build` refuses type errors. `dev` only reports them, after the app has been updated.
- A front end with its own build is not checked, since its files may need other tools.

### Tests

- Tests are files named like `orders.test.ts`, anywhere outside `client/`. They import `test` and `expect` from `script-server/test`.
- They run as app code in a locked-down worker of their own. Each test starts from a fresh copy and may take 30 seconds.
- `app.call(name, input)` goes through the real HTTP routes to the app's own workers, so limits and access rules are the real ones.
- For this, a worker can ask the server for something during a call. The server decides for each program whether that is allowed, and treats every request as hostile. In finished apps this is `fetch`, if the app allows any hosts. `db` will use the same way.

### Attaching

- `libsui`, as tested in spike E. The CLI refuses apps over 2 GB and runtimes that already have an app.
- `build --target linux-x64` writes `dist/my-app-1.4.0-linux-x64`. Without `--target`, it builds for the developer's own system.
- Each runtime contains a note with its version and system. The CLI refuses one that does not match.
- A running server keeps working when a deploy replaces its file, because on Linux its workers start from the original program. On macOS, which is for development only, it needs a restart.
- Startup checks the hash of the app's index, and each file on first use.
- The executable records the app version, runtime version and a content hash.
- A runtime is a single stripped file, without a V8 snapshot of its own. The server makes one from the app at startup (decision 32).

## Code layout

Product code starts in a new Cargo workspace at the top of the repository. It does not import from `spikes/`; useful parts are rewritten with tests.

| Crate | Holds |
|---|---|
| `bundle` | The app bundle format, shared by both programs |
| `build` | Rolldown, Lightning CSS and the rules above |
| `executable` | Attaching a bundle to a runtime, and finding it again |
| `cli` | The commands |
| `engine` | All use of `deno_core` (risk 1) |
| `sandbox` | Starts worker processes and locks them down |
| `runtime` | The server process and its workers |
| `dev-runtime` | What `dev` adds: replacing the running app, reloading the browser and showing errors |

## Steps

Each ends with something that runs:

1. **Workspace, bundle format and bundler.** `build` writes `dist/app.bundle`. CI runs the tests on macOS and Linux. *Built 2026-12-15. Tested on macOS and Linux arm64; CI has not run yet, because the repository is not on GitHub.*
2. **Engine and runtime.** Also the first step that can read `app.config.ts`, so front ends with their own build command start here. The runtime serves a bundle's static files, and runs its endpoints in locked-down workers. Only as much HTTP as `dev` needs; phase 05 does the rest. *Built 2026-12-15. Tested on macOS and Linux arm64.*
3. **Executables.** `build --target` attaches the app. Runtimes are files next to the CLI, such as `script-server-runtime-linux-x64`. Downloading them starts with the first release, in phase 11. *Built 2026-12-15. macOS and Linux arm64 each built a program for the other, with identical bytes. Linux x64 is untested.*
4. **`dev`.** Watching, reloading and errors in the browser. *Built 2026-12-15. Tested on macOS, also in Chrome, and on Linux arm64.* Type errors appear in the terminal only.
5. **`check`, `test` and `new`.** Type checking, a basic test runner and the template. Access rules, databases and test users arrive with phases 04, 06 and 07. *Built 2026-12-15. Tested on macOS and Linux arm64.*

## Done when

- A sample project builds to one executable that runs on a clean machine with nothing else installed.
- Editing an endpoint or client file shows up in the browser without a manual restart.
- An npm package that needs `fs` fails the build with a readable message.
- CI runs the test suite on every supported platform.
