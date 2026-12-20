# Pages

The front end is in `client/`: `index.html`, and what it links, built with its
TypeScript and CSS. New projects write it with [Preact](https://preactjs.com),
which is built in. There is nothing to install.

```tsx
import { render } from "preact";
import { signal } from "@preact/signals";
import { call } from "loyal-server/client";

const orders = signal<{ sku: string; total: number }[]>([]);

function Orders() {
  return (
    <ul>
      {orders.value.map((order) => (
        <li key={order.sku}>{order.sku}: {order.total}</li>
      ))}
    </ul>
  );
}

render(<Orders />, document.body);
orders.value = await call("orders.list");
```

## What is built in

| Import | Version |
|---|---|
| `preact`, `preact/hooks` and JSX | 11.3.0 |
| `@preact/signals` | 2.12.0 |
| `@preact/signals-core` | 1.15.0 |

[Preact's guide](https://preactjs.com/guide/v10/getting-started) applies. A
page that imports none of these gets none of their code. With all of them, it
adds about 9 kB, compressed.

JSX needs `"jsxImportSource": "preact"` in `client/tsconfig.json`, which new
projects have:

```json
{
  "extends": "../.loyal-server/client.json",
  "compilerOptions": { "jsxImportSource": "preact" }
}
```

A package that the project has installed in `node_modules` is used instead of
the built-in one, so that you can choose another version.

## Data

`call` of `loyal-server/client` calls an endpoint by its name, with the types
of its input and output, and throws `CallError`. `getUser`, `signIn` and
`signOut` are there too; see [Users](users.md).

## Style

Import a style sheet, or a CSS module for names that stay in one file. The
[colors of the theme](operating.md#colors-and-logo) are CSS variables.

## What browsers refuse

Pages run only the app's own script files: no inline scripts, and nothing from
other sites unless `browser` in `app.config.ts` lists them. Text in JSX stays
text. `dangerouslySetInnerHTML` makes HTML from it, and `check` warns where it
is used.

## Another framework

React, Vue, Svelte and others work too. A React app installs `react` and needs
no `jsxImportSource`. A front end with a build of its own is named in
`app.config.ts`, as [Endpoints](endpoints.md) describes, and installs what it
uses.
