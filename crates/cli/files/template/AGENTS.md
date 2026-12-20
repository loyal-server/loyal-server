# Working on this app

It is built with loyal-server. Run `loyal-server check` after changes, and
`loyal-server test`.

- `endpoints/` holds the server's code, one endpoint in a file. It has no Node
  APIs and no browser: only the language, and what the handler gets.
- `client/` is the page. Write it in TypeScript with [Preact](https://preactjs.com),
  which is built in, with nothing to install: `preact`, `preact/hooks`,
  `@preact/signals`.
- Get data with `call("endpoint.name", input)` from `loyal-server/client`, not
  with `fetch`. It throws `CallError`.
- Do not use `dangerouslySetInnerHTML`, `innerHTML` or inline scripts. Browsers
  run only the app's own script files.
- Give every control a label, and use `button` for what is pressed and `a` for
  what goes somewhere.
- Colors come from `var(--theme-text)` and the other `--theme-` variables, so
  that the dashboard's theme applies.
