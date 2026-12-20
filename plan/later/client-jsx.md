# After v1: Client JSX and signals

Planned in [17-client-jsx.md](../17-client-jsx.md), which holds where the two differ.

**Goal:** pages are written in JSX by default, with a small built-in runtime and signals, so that people and coding agents have one blessed way to build a client without installing a framework.

## Why

- The build already compiles JSX (decision 34), and `client.json` sets `"jsx": "react-jsx"`, but nothing provides the `jsx-runtime` module. Today JSX only works if the user installs React or Preact.
- The example client is hand-written `document.createElement` and `hidden` toggling, which is what an agent would copy.
- This is client-side only. Endpoints run in workers without a DOM, and server-side rendering stays out of scope (decision 8).
- [jdom](https://www.npmjs.com/package/jdom) is close in spirit but is not a JSX runtime: function components are called with `new`, there are no fragments, numbers, `null`, `false` and nested arrays in children are dropped, props are assigned as DOM properties (so `class`, `onClick`, `aria-*` and `disabled={false}` do not follow JSX conventions), and it touches `document` on import. **Decision:** a fresh runtime that keeps only its good parts (real DOM nodes, no virtual DOM, SVG, style objects, tiny). No dependency on the jdom package.

## Scope

### `loyal-server/jsx-runtime`

- Exports `jsx`, `jsxs`, `Fragment` and `jsxDEV`, used through `jsxImportSource: "loyal-server"`.
- Returns real DOM nodes. Children may be strings, numbers, nodes and nested arrays; `null`, `false` and `undefined` render nothing.
- Function components are plain functions `(props) => Node`.
- Props: `class`, `for`, `style` (object or string), `data-*` and `aria-*` as attributes, boolean attributes, `onClick`-style events, and a `ref` callback.
- No `innerHTML` prop, because of the threat model. Any escape hatch is explicit and documented.
- SVG: the namespace is switched on `svg` and its descendants.
- Types: `JSX.IntrinsicElements` from `lib.dom` and `JSX.Element = Node`, so `check` catches wrong props.

### Signals

- `signal(initial)`, `computed(fn)` and `effect(fn)`, with automatic dependency tracking, disposal and microtask batching. About 100 to 150 lines. No context, hooks or lifecycle API.
- JSX integration: a signal or function child is a live binding, function-valued props that are not events bind attributes, `<For each>` renders lists and `<Show when>` renders conditionals. Cleanup follows node removal.
- `render(node, container)` mounts a tree.
- `call()` from `loyal-server/client` stays the only data path.

### Guidance for coding agents

- New `docs/client.md`: one blessed layout (`index.html` and `main.tsx`), function components, `call()` for data, CSS modules, no framework, with a short do and don't list.
- A client section in `docs/agents.md` and in the agent files that `init` writes: file layout, JSX conventions, accessibility basics, and forbidden patterns (`innerHTML`, inline scripts, global `fetch`, Node APIs).
- The example app's `client/main.ts` becomes `main.tsx` and uses signals for the user, the orders list and the status text.
- Other frameworks still work through `client: { command }`.

## Files

- The runtime, next to the `loyal-server/client` module that `crates/build` writes into `.loyal-server/` (`jsx-runtime.js` and `jsx-runtime.d.ts` beside `call.js` and `client.d.ts`).
- The client tsconfig template (`jsxImportSource`), and the bundler resolving `loyal-server/jsx-runtime` (`crates/bundle`, [build toolchain](../03-build-toolchain.md)).
- `examples/orders/client/`, `docs/quick-start.md`, `docs/agents.md`, `docs/client.md`, and `docs/reference/module.md` (made from the code).
- [Decisions](../00-decisions.md): a new row saying the client JSX runtime is built in, modelled on jdom and not depending on it.

## Later still

- A string-rendering variant of the same factory could run in a worker for server-side rendering. Not planned; it needs decision 8 to change.

## Done when

- Runtime tests pass, with a DOM supplied by the test setup or a headless browser (decide when building).
- A type test shows that a wrong prop on `<input>` fails `check`.
- The example app builds and, in `dev`, still lists prices, signs in and out, and places orders.
- The docs tests that follow the quick start pass.
- The client runtime with signals is a few KB in the bundle.
