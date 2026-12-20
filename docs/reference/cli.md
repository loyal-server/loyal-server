# The CLI

Written by a test from what `loyal-server` says about itself. Do not change it here.

## `loyal-server`

```text
Builds an app server from a folder of JavaScript or TypeScript

Usage: loyal-server <COMMAND>

Commands:
  new         Create a project in a new folder
  dev         Run a project on this computer, and update it on every save
  screenshot  Take pictures of the app's landing page, light and dark, for the dashboard. Needs Chrome or Chromium, which CHROME can name
  migration   Add a file with SQL that changes the app's database
  settings    Show the settings and features of the app that `dev` runs, or change them
  check       Look for mistakes: types, config, endpoints and packages
  test        Run the tests of a project, in files named like tests/orders.test.ts
  build       Check a project and build it into one executable, in dist/
  help        Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

### `loyal-server new`

```text
Create a project in a new folder

Usage: loyal-server new <PROJECT>

Arguments:
  <PROJECT>  The folder, which also names the app

Options:
  -h, --help  Print help
```

### `loyal-server dev`

```text
Run a project on this computer, and update it on every save

Usage: loyal-server dev [OPTIONS] [PROJECT]

Arguments:
  [PROJECT]  The project's folder [default: .]

Options:
      --port <PORT>              [default: 3000]
      --admin-port <ADMIN_PORT>  For the admin dashboard [default: 3001]
      --reset                    Start with a new database. Deletes what is in the current one
  -h, --help                     Print help
```

### `loyal-server screenshot`

```text
Take pictures of the app's landing page, light and dark, for the dashboard. Needs Chrome or Chromium, which CHROME can name

Usage: loyal-server screenshot [OPTIONS] [PROJECT]

Arguments:
  [PROJECT]  The project's folder [default: .]

Options:
      --url <URL>  Of a running site to take them of, such as staging [default: run the project with its seed]
  -h, --help       Print help
```

### `loyal-server migration`

```text
Add a file with SQL that changes the app's database

Usage: loyal-server migration <TITLE> [PROJECT]

Arguments:
  <TITLE>    What it does, such as add_orders
  [PROJECT]  The project's folder [default: .]

Options:
  -h, --help  Print help
```

### `loyal-server settings`

```text
Show the settings and features of the app that `dev` runs, or change them

Usage: loyal-server settings [OPTIONS] [COMMAND]

Commands:
  set    Give a setting another value, or turn a feature on or off
  reset  Go back to the default
  help   Print this message or the help of the given subcommand(s)

Options:
      --project <PROJECT>  The project's folder [default: .]
  -h, --help               Print help
```

#### `loyal-server settings set`

```text
Give a setting another value, or turn a feature on or off

Usage: loyal-server settings set [OPTIONS] <NAME> <VALUE>

Arguments:
  <NAME>   
  <VALUE>  Text without quotes, a number, true or false, or JSON. For features, on, off, a role such as staff, or a share of users such as 20%

Options:
      --project <PROJECT>  The project's folder [default: .]
  -h, --help               Print help
```

#### `loyal-server settings reset`

```text
Go back to the default

Usage: loyal-server settings reset [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --project <PROJECT>  The project's folder [default: .]
  -h, --help               Print help
```

### `loyal-server check`

```text
Look for mistakes: types, config, endpoints and packages

Usage: loyal-server check [OPTIONS] [PROJECT]

Arguments:
  [PROJECT]  The project's folder [default: .]

Options:
      --json  Print the app's config and endpoints as JSON
  -h, --help  Print help
```

### `loyal-server test`

```text
Run the tests of a project, in files named like tests/orders.test.ts

Usage: loyal-server test [PROJECT]

Arguments:
  [PROJECT]  The project's folder [default: .]

Options:
  -h, --help  Print help
```

### `loyal-server build`

```text
Check a project and build it into one executable, in dist/

Usage: loyal-server build [OPTIONS] [PROJECT]

Arguments:
  [PROJECT]  The project's folder [default: .]

Options:
      --target <TARGET>  The system it is for: linux-x64, linux-arm64 or macos-arm64. Can be given several times [default: this one]
  -h, --help             Print help
```

