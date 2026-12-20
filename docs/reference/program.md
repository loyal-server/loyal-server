# The app's program

What `build` makes, here called `my-app`, as it is on Linux. Written by a test from what the program says about itself. Do not change it here.

## `my-app`

```text
Usage: my-app <COMMAND>

Commands:
  serve     Serve the app
  check     Check the environment and the data folder, and change nothing. Also works while another version of the app uses them
  describe  Load the app and print its config and endpoints as JSON
  verify    Check that no file of the app is damaged
  snapshot  Copies of all data, kept in the data folder
  settings  Show settings and features, or change them. Also works while the app runs
  theme     The colors and logo: print, replace or reset them. Also works while the app runs
  users     Show all users, or change one. Also works while the app runs
  logs      Show the last requests and log lines. Also works while the app runs
  stats     Show calls, errors and times of each endpoint. Also works while the app runs
  audit     Show who changed what: the operator, users their own accounts, and admins
  admin     Show the admins of the dashboard, or change one. Also works while the app runs
  systemd   Print a systemd unit that runs this program as a service, with how to install it
  help      Print this message or the help of the given subcommand(s)

Options:
  -h, --help     Print help
  -V, --version  Print version
```

### `my-app serve`

```text
Serve the app

Usage: my-app serve [OPTIONS] [BUNDLE]

Arguments:
  [BUNDLE]  The app, if none is attached to this program

Options:
      --host <HOST>
          [default: 127.0.0.1]
      --port <PORT>
          [default: 3000]
      --workers <WORKERS>
          Worker processes [default: one per processor, at most 8]
      --calls-per-worker <CALLS_PER_WORKER>
          Calls that each worker can run at the same time [default: 16]
      --worker-memory <WORKER_MEMORY>
          Most memory one worker may use, in MB. Needs a systemd service with Delegate=yes, such as the command systemd prints
  -h, --help
          Print help
```

### `my-app check`

```text
Check the environment and the data folder, and change nothing. Also works while another version of the app uses them

Usage: my-app check [BUNDLE]

Arguments:
  [BUNDLE]  The app, if none is attached to this program

Options:
  -h, --help  Print help
```

### `my-app describe`

```text
Load the app and print its config and endpoints as JSON

Usage: my-app describe [BUNDLE]

Arguments:
  [BUNDLE]  The app, if none is attached to this program

Options:
  -h, --help  Print help
```

### `my-app verify`

```text
Check that no file of the app is damaged

Usage: my-app verify [BUNDLE]

Arguments:
  [BUNDLE]  The app, if none is attached to this program

Options:
  -h, --help  Print help
```

### `my-app snapshot`

```text
Copies of all data, kept in the data folder

Usage: my-app snapshot <COMMAND>

Commands:
  create   Make one now. Also works while the app runs
  list     Show all, the newest first
  restore  Replace all data with a snapshot. The app must be stopped
  help     Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

#### `my-app snapshot create`

```text
Make one now. Also works while the app runs

Usage: my-app snapshot create

Options:
  -h, --help  Print help
```

#### `my-app snapshot list`

```text
Show all, the newest first

Usage: my-app snapshot list

Options:
  -h, --help  Print help
```

#### `my-app snapshot restore`

```text
Replace all data with a snapshot. The app must be stopped

Usage: my-app snapshot restore [OPTIONS] <NAME> [BUNDLE]

Arguments:
  <NAME>    
  [BUNDLE]  The app, if none is attached to this program

Options:
      --yes   Do not ask before replacing the data
  -h, --help  Print help
```

### `my-app settings`

```text
Show settings and features, or change them. Also works while the app runs

Usage: my-app settings [OPTIONS] [COMMAND]

Commands:
  set    Give a setting another value, or turn a feature on or off
  reset  Go back to the default
  help   Print this message or the help of the given subcommand(s)

Options:
      --bundle <FILE>  The app, if none is attached to this program
  -h, --help           Print help
```

#### `my-app settings set`

```text
Give a setting another value, or turn a feature on or off

Usage: my-app settings set <NAME> <VALUE>

Arguments:
  <NAME>   
  <VALUE>  Text without quotes, a number, true or false, or JSON. For features, on, off, a role such as staff, or a share of users such as 20%

Options:
  -h, --help  Print help
```

#### `my-app settings reset`

```text
Go back to the default

Usage: my-app settings reset <NAME>

Arguments:
  <NAME>  

Options:
  -h, --help  Print help
```

### `my-app theme`

```text
The colors and logo: print, replace or reset them. Also works while the app runs

Usage: my-app theme <COMMAND>

Commands:
  export  Print the theme as JSON, to import it elsewhere
  import  Replace the whole theme with one that was exported
  reset   Go back to the default colors, without a logo
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

#### `my-app theme export`

```text
Print the theme as JSON, to import it elsewhere

Usage: my-app theme export

Options:
  -h, --help  Print help
```

#### `my-app theme import`

```text
Replace the whole theme with one that was exported

Usage: my-app theme import <FILE>

Arguments:
  <FILE>  What export printed

Options:
  -h, --help  Print help
```

#### `my-app theme reset`

```text
Go back to the default colors, without a logo

Usage: my-app theme reset

Options:
  -h, --help  Print help
```

### `my-app users`

```text
Show all users, or change one. Also works while the app runs

Usage: my-app users [OPTIONS] [COMMAND]

Commands:
  invite      Print a link with which somebody can make an account, for 7 days
  link        Print a link with which a user can choose a new password, for 1 hour
  role        Give a user another role
  sign-out    End all sessions of a user
  disable     Keep a user out, but keep the account. Ends sessions, API tokens and agents
  enable      Let a disabled user in again
  disconnect  End every agent that a user connected
  delete      Delete an account or an invitation. What the app has stored about the user stays
  help        Print this message or the help of the given subcommand(s)

Options:
      --bundle <FILE>  The app, if none is attached to this program
  -h, --help           Print help
```

#### `my-app users invite`

```text
Print a link with which somebody can make an account, for 7 days

Usage: my-app users invite [OPTIONS] <EMAIL>

Arguments:
  <EMAIL>  

Options:
      --role <ROLE>  [default: the first role of the app]
  -h, --help         Print help
```

#### `my-app users link`

```text
Print a link with which a user can choose a new password, for 1 hour

Usage: my-app users link <EMAIL>

Arguments:
  <EMAIL>  

Options:
  -h, --help  Print help
```

#### `my-app users role`

```text
Give a user another role

Usage: my-app users role <EMAIL> <ROLE>

Arguments:
  <EMAIL>  
  <ROLE>   

Options:
  -h, --help  Print help
```

#### `my-app users sign-out`

```text
End all sessions of a user

Usage: my-app users sign-out [OPTIONS] <EMAIL>

Arguments:
  <EMAIL>  

Options:
      --tokens  Also end their API tokens
  -h, --help    Print help
```

#### `my-app users disable`

```text
Keep a user out, but keep the account. Ends sessions, API tokens and agents

Usage: my-app users disable <EMAIL>

Arguments:
  <EMAIL>  

Options:
  -h, --help  Print help
```

#### `my-app users enable`

```text
Let a disabled user in again

Usage: my-app users enable <EMAIL>

Arguments:
  <EMAIL>  

Options:
  -h, --help  Print help
```

#### `my-app users disconnect`

```text
End every agent that a user connected

Usage: my-app users disconnect <EMAIL>

Arguments:
  <EMAIL>  

Options:
  -h, --help  Print help
```

#### `my-app users delete`

```text
Delete an account or an invitation. What the app has stored about the user stays

Usage: my-app users delete <EMAIL>

Arguments:
  <EMAIL>  

Options:
  -h, --help  Print help
```

### `my-app logs`

```text
Show the last requests and log lines. Also works while the app runs

Usage: my-app logs [OPTIONS]

Options:
      --request <ID>     One request, with all of its lines, by the ID in its answer
      --endpoint <NAME>  Only the calls of this endpoint
      --errors           Only requests that failed, with a status of 500 or more or an error in their lines
      --since <TIME>     Only what happened since then, such as 30m, 12h or 7d
      --limit <LIMIT>    How many requests and lines at most [default: 50]
      --json             One JSON object per line, for programs
  -h, --help             Print help
```

### `my-app stats`

```text
Show calls, errors and times of each endpoint. Also works while the app runs

Usage: my-app stats [OPTIONS]

Options:
      --since <TIME>  The time to look at, up to now, such as 30m, 12h or 7d [default: 1h]
      --json          One JSON object per line, for programs
  -h, --help          Print help
```

### `my-app audit`

```text
Show who changed what: the operator, users their own accounts, and admins

Usage: my-app audit [OPTIONS]

Options:
      --user <USER>    Only what this user did, or what was done to them, by email address or ID
      --since <TIME>   Only what happened since then, such as 12h, 30d or 365d
      --limit <LIMIT>  How many entries at most [default: 50]
      --json           One JSON object per line, for programs
  -h, --help           Print help
```

### `my-app admin`

```text
Show the admins of the dashboard, or change one. Also works while the app runs

Usage: my-app admin [COMMAND]

Commands:
  invite    Print a one-time code for a new admin, or for one who needs another passkey. It works for 1 hour
  role      Give an admin another role: viewer, admin or owner
  sign-out  End all sessions of an admin
  remove    Remove an admin, with their passkeys
  help      Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

#### `my-app admin invite`

```text
Print a one-time code for a new admin, or for one who needs another passkey. It works for 1 hour

Usage: my-app admin invite [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --role <ROLE>  viewer, admin or owner. [default for new admins: viewer]
  -h, --help         Print help
```

#### `my-app admin role`

```text
Give an admin another role: viewer, admin or owner

Usage: my-app admin role <NAME> <ROLE>

Arguments:
  <NAME>  
  <ROLE>  

Options:
  -h, --help  Print help
```

#### `my-app admin sign-out`

```text
End all sessions of an admin

Usage: my-app admin sign-out <NAME>

Arguments:
  <NAME>  

Options:
  -h, --help  Print help
```

#### `my-app admin remove`

```text
Remove an admin, with their passkeys

Usage: my-app admin remove <NAME>

Arguments:
  <NAME>  

Options:
  -h, --help  Print help
```

### `my-app systemd`

```text
Print a systemd unit that runs this program as a service, with how to install it

Usage: my-app systemd [OPTIONS]

Options:
      --name <NAME>
          Of the service, its user and its folders [default: from the app's name]
      --host <HOST>
          [default: 127.0.0.1]
      --port <PORT>
          [default: 3000]
      --workers <WORKERS>
          Worker processes [default: one per processor, at most 8]
      --calls-per-worker <CALLS_PER_WORKER>
          Calls that each worker can run at the same time [default: 16]
      --worker-memory <WORKER_MEMORY>
          Most memory one worker may use, in MB [default: 512]
  -h, --help
          Print help
```

