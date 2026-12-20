# What stays stable

From version 1.0, loyal-server follows [semantic versioning](https://semver.org)
for everything that app code and operators touch. A minor or patch version
does not break it. Before 1.0, minor versions may break it, and their release
notes say how.

## Stable

- `app.config.ts`, and what it can contain.
- The `loyal-server` module: `defineApp`, `defineEndpoint`, `defineSeed`,
  `schema`, `sql` and what handlers get. Also `loyal-server/client` for pages,
  and `loyal-server/test` for tests. The [reference](reference/module.md) lists
  them.
- How endpoints answer: paths, methods, input and output, and the codes of
  errors that every endpoint can have, such as `invalid_input`.
- The CLI's commands and options, and their output where scripts read it:
  `check --json`, and whether a command succeeds.
- The commands and options of an app's program, and the output of `--json`.
- The environment values of [Operating](operating.md#settings).
- The addresses of the server's own pages, such as `/auth/sign-in`, `/mcp` and
  `/oauth/authorize`.
- For pages: `/_app/theme.css` with its `--theme-` colors, `/_app/theme.js` and
  `/_app/logo`, and what `my-app theme export` prints.
- The built-in Preact and signals keep their major versions.
- The data folder. A newer version always upgrades it in place. An older
  version never reads it after that, and says which snapshot to restore.

## How something stable changes

Something stable that goes away is deprecated first, for at least one minor
version: it still works, the release notes say what replaces it, your editor
crosses it out, and `loyal-server check` and `build` warn where it is used,
with the file and line. Only a new major version removes it.

Security fixes are the exception. If something stable cannot stay as it is
without leaving users open to attack, it changes in a minor or patch
version, and the release notes and advisory say so.

## Not stable

These can change in any version:

- The dashboard's JSON API, which only the dashboard uses.
- Log lines meant for people, such as those of `LOG_FORMAT=text` and of
  commands without `--json`. JSON log lines keep their fields, and may get
  more.
- The format of the bundle inside an app's program, and of the files in
  `.loyal-server/`.
- Messages of errors and warnings, but not their codes.
- How the server works inside, such as its worker processes and how they are
  limited.

An app's program carries its own runtime, so it keeps working as it was
built, whatever later versions of loyal-server do. Upgrading loyal-server
changes an app only when it is built again.
