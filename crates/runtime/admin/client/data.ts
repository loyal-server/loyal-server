// The app's data: tables and their rows, edits, queries, migrations and
// snapshots. Values are only ever shown as text: a stored script must not run with
// an admin's rights.
import { ApiError, get, post } from "./api.ts";
import { change, copyable, may, said, tell } from "./change.ts";
import { type Look, lookQuery } from "./datatable.ts";
import { fill, h, nodes } from "./dom.ts";
import { sqlEditor } from "./editor.ts";
import { bytes, milliseconds, table, time } from "./format.ts";
import { problem } from "./passkeys.ts";
import { queries, remember } from "./history.ts";
import { link, navigate, withQuery } from "./router.ts";

interface Column {
  name: string;
  type: string;
  notNull: boolean;
  default: string | null;
  key: number;
}

interface Table {
  name: string;
  view: boolean;
  editable: boolean;
  columns: Column[];
}

interface Overview {
  tables: Table[];
  migrations: { name: string; appliedAt: string; appVersion: string; rollbackSafe: boolean }[];
  snapshots: { name: string; createdMs: number; bytes: number }[];
  restore: string;
}

type Row = Record<string, unknown>;

interface Rows {
  table: string;
  columns: string[];
  key: string[] | null;
  rows: Row[];
  page: number;
  more: boolean;
}

interface Result {
  columns: string[];
  rows: Row[];
  cut: boolean;
  changes: number;
  tookMs: number;
}

/// Long values are cut, with a button that shows all of it.
const SHORT = 100;

function isBytes(value: unknown): value is { base64: string } {
  return typeof value === "object" && value !== null && "base64" in value;
}

function valueText(value: unknown): string {
  if (value === null || value === undefined) return "NULL";
  if (isBytes(value)) return `${Math.floor((value.base64.length * 3) / 4) - (value.base64.match(/=+$/)?.[0].length ?? 0)} bytes`;
  return String(value);
}

function cell(value: unknown): Node {
  const text = valueText(value);
  const quiet = value === null || value === undefined || isBytes(value);
  if (text.length <= SHORT) return h("td", { class: quiet ? "quiet" : null }, text);
  const shown = h("span", {}, `${text.slice(0, SHORT)}…`);
  const button = h("button", { type: "button", class: "small" }, "Show all");
  button.addEventListener("click", () => {
    const isCut = shown.textContent!.endsWith("…");
    shown.textContent = isCut ? text : `${text.slice(0, SHORT)}…`;
    button.textContent = isCut ? "Show less" : "Show all";
  });
  return h("td", {}, shown, " ", button);
}

function rowsTable(caption: string, columns: string[], rows: Row[], extra?: (row: Row) => Node, remote?: { more: boolean; page: (look: Look) => Promise<Rows> }): Node {
  const head = extra ? [...columns, "Change"] : columns;
  const body = (rows: Row[]) => rows.map((row) => h("tr", {}, columns.map((name) => cell(row[name])), extra && h("td", { class: "actions" }, extra(row))));
  return h(
    "div",
    { class: "wide" },
    table(
      caption,
      head,
      body(rows),
      [],
      remote && {
        keys: columns.map((name) => ({ sort: name, filter: name })),
        more: remote.more,
        load: async (look) => {
          const found = await remote.page(look);
          return { rows: body(found.rows), more: found.more };
        },
      },
    ),
  );
}

/// Each has an address of its own.
const TABS = [
  ["", "Tables"],
  ["query", "Query"],
  ["migrations", "Migrations"],
  ["snapshots", "Snapshots"],
] as const;

function tabs(current: string): Node {
  return h(
    "nav",
    { class: "tabs", "aria-label": "Data" },
    h(
      "ul",
      {},
      TABS.map(([tab, title]) => {
        const anchor = link(withQuery("/data", { tab }), title);
        if (tab === current) anchor.setAttribute("aria-current", "page");
        return h("li", {}, anchor);
      }),
    ),
  );
}

export async function data(): Promise<Node[]> {
  const query = new URLSearchParams(location.search);
  const name = query.get("table");
  if (name !== null) return [tabs(""), ...(await tableScreen(name))];
  const asked = query.get("tab") ?? "";
  const tab = TABS.some(([one]) => one === asked) ? asked : "";
  const found = await get<Overview>("/api/data");
  if (tab === "query") return [tabs(tab), queryTool(found.tables)];
  if (tab === "snapshots") return [tabs(tab), snapshots(found)];
  if (tab === "migrations") {
    return nodes(
      tabs(tab),
      h("h2", {}, "Migrations that ran"),
      found.migrations.length
        ? h(
            "div",
            { class: "wide" },
            table(
              "Migrations that ran",
              ["Name", "Ran", "With version", "Older version still works"],
              found.migrations.map((one) =>
                h("tr", {}, h("th", { scope: "row" }, h("code", {}, one.name)), h("td", {}, time(one.appliedAt)), h("td", {}, one.appVersion), h("td", {}, one.rollbackSafe ? "yes" : "no")),
              ),
            ),
          )
        : h("p", {}, "None yet."),
    );
  }
  return nodes(
    tabs(tab),
    h("h2", {}, "Tables"),
    found.tables.length
      ? h(
          "div",
          { class: "wide" },
          table(
            "Tables",
            ["Name", "Kind", "Columns"],
            found.tables.map((one) =>
              h(
                "tr",
                {},
                h("th", { scope: "row" }, link(withQuery("/data", { table: one.name }), one.name)),
                h("td", {}, one.view ? "view" : "table"),
                h("td", {}, one.columns.map((column) => column.name).join(", ")),
              ),
            ),
          ),
        )
      : h("p", {}, "The app has no tables yet. Migrations make them."),
  );
}

function queryTool(tables: Table[]): Node {
  const editor = sqlEditor("sql", tables, () => form.requestSubmit());
  const sql = editor.field;
  const recent = h("select", { id: "sql-recent" });
  const recentPlace = h("p", { class: "copy-row" }, h("label", { for: "sql-recent" }, "Recent queries"), recent);
  const listed = () => {
    const all = queries();
    recentPlace.hidden = !all.length;
    fill(
      recent,
      h("option", { value: "" }, "Choose one to edit or run again"),
      all.map((one, at) => h("option", { value: at }, one.replaceAll(/\s+/g, " ").slice(0, 80))),
    );
  };
  recent.addEventListener("change", () => {
    const one = queries()[Number(recent.value)];
    if (recent.value && one !== undefined) editor.set(one);
  });
  listed();
  const write = h("input", { type: "checkbox", id: "sql-write" });
  const status = said();
  const result = h("div", { "aria-live": "polite" });
  const button = h("button", { class: "primary" }, "Run");
  const form = h(
    "form",
    { class: "stack wide-form" },
    h("label", { for: "sql" }, "SQL"),
    editor.node,
    h("small", { id: "sql-hint", class: "hint" }, "One query. It stops after 5 seconds, and shows at most 1,000 rows. It cannot change tables, or read the server's own. Ctrl or ⌘ with Enter runs it, Ctrl with Space completes."),
    recentPlace,
    may("owner") && h("p", { class: "check" }, write, h("label", { for: "sql-write" }, "Let it write. The query is kept in the audit trail")),
    button,
    status,
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (button.disabled) return;
    button.disabled = true;
    remember(sql.value);
    listed();
    tell(status, "Running…");
    fill(result);
    try {
      const body = { sql: sql.value, write: write.checked };
      const found = write.checked
        ? await change<Result>("/api/data/query", body, "Run this query, which can change data")
        : await post<Result>("/api/data/query", body);
      if (!found) {
        tell(status, "Not run.");
        return;
      }
      const changed = write.checked ? ` Rows changed: ${found.changes}.` : "";
      const cut = found.cut ? " Only the first 1,000 rows are shown." : "";
      tell(status, `${found.rows.length} rows in ${milliseconds(found.tookMs)}.${changed}${cut}`);
      if (found.rows.length) fill(result, rowsTable("Result", found.columns, found.rows));
    } catch (error) {
      tell(status, error instanceof ApiError ? error.message : problem(error), true);
    } finally {
      button.disabled = false;
    }
  });
  return h("section", { "aria-labelledby": "query-heading" }, h("h2", { id: "query-heading" }, "Query"), form, result);
}

function snapshots(found: Overview): Node {
  const status = said();
  const take = h("button", { type: "button" }, "Take a snapshot");
  take.addEventListener("click", async () => {
    take.disabled = true;
    tell(status, "Taking a snapshot…");
    try {
      const made = await post<{ name: string }>("/api/data/snapshot");
      tell(status, `Took ${made.name}.`);
      navigate(location.pathname + location.search);
    } catch (error) {
      tell(status, problem(error), true);
      take.disabled = false;
    }
  });
  return h(
    "section",
    { "aria-labelledby": "snapshots-heading" },
    h("h2", { id: "snapshots-heading" }, "Snapshots"),
    h("p", {}, "A snapshot holds all data. The server takes one each day, and before migrations. Restoring one replaces all data, so it needs the server stopped: stop it, then run the command shown."),
    may("admin") && h("p", {}, take),
    status,
    found.snapshots.length
      ? h(
          "div",
          { class: "wide snapshots" },
          table(
            "Snapshots",
            ["Name", "Taken", "Size", "To restore it"],
            found.snapshots.map((one) =>
              h(
                "tr",
                {},
                h("th", { scope: "row" }, h("code", {}, one.name)),
                h("td", {}, time(new Date(one.createdMs).toISOString())),
                h("td", { class: "number" }, bytes(one.bytes)),
                h("td", {}, copyable(`Command for ${one.name}`, `${found.restore} ${one.name}`)),
              ),
            ),
            [2],
          ),
        )
      : h("p", {}, "None yet."),
  );
}

async function tableScreen(name: string): Promise<Node[]> {
  const page = (more: Record<string, string>) => get<Rows>(withQuery("/api/data/rows", { table: name, ...more }));
  const [found, rows] = await Promise.all([
    get<Overview>("/api/data"),
    page({}),
  ]);
  const about = found.tables.find((one) => one.name === name)!;
  const editable = about.editable && !!rows.key && may("admin");
  const status = said();
  const editing = h("div", {});
  const columns = about.columns;
  const keyOf = (row: Row) => Object.fromEntries((rows.key ?? []).map((name) => [name, row[name]]));
  const keyText = (row: Row) => (rows.key ?? []).map((name) => `${name} ${valueText(row[name])}`).join(", ");

  const edit = (row: Row | null) => {
    fill(editing, rowForm(about, rows.key ?? [], row, status, () => fill(editing)));
    editing.querySelector<HTMLElement>("input:not([readonly]), textarea")?.focus();
  };
  const remove = async (row: Row) => {
    try {
      const done = await change("/api/data/delete", { table: name, key: keyOf(row), before: row }, `Delete the row ${keyText(row)} of ${name}`);
      if (done) navigate(location.pathname + location.search);
    } catch (error) {
      tell(status, problem(error), true);
    }
  };
  const actions = editable
    ? (row: Row) =>
        h(
          "span",
          {},
          h("button", { type: "button", onclick: () => edit(row), "aria-label": `Edit the row ${keyText(row)}` }, "Edit"),
          " ",
          h("button", { type: "button", onclick: () => remove(row), "aria-label": `Delete the row ${keyText(row)}` }, "Delete"),
        )
    : undefined;
  return nodes(
    h("p", {}, link("/data", "All tables")),
    h("h2", {}, `${about.view ? "View" : "Table"} ${name}`),
    h(
      "dl",
      { class: "facts" },
      columns.map((column) => [
        h("dt", {}, column.name),
        h("dd", {}, [column.type || "any type", column.key ? "key" : "", column.notNull ? "not null" : "", column.default !== null ? `default ${column.default}` : ""].filter(Boolean).join(", ")),
      ]),
    ),
    !about.editable && !about.view && h("p", {}, "Its rows cannot be named, so the dashboard does not change them."),
    editable && h("p", {}, h("button", { type: "button", onclick: () => edit(null) }, "Add a row")),
    status,
    editing,
    rows.rows.length
      ? rowsTable(`Rows of ${name}`, rows.columns, rows.rows, actions, { more: rows.more, page: (look) => page(lookQuery(look)) })
      : h("p", {}, "It has no rows."),
  );
}

/// What was typed, as the column's type wants it. `undefined` if it is left out.
function parse(column: Column, text: string, isNull: boolean): unknown {
  if (isNull) return null;
  const type = column.type.toUpperCase();
  if (type.includes("INT")) {
    if (!/^-?\d+$/.test(text.trim())) throw new Error(`${column.name} takes a whole number`);
    return Number(text);
  }
  if (["REAL", "FLOA", "DOUB"].some((part) => type.includes(part))) {
    const number = Number(text);
    if (text.trim() === "" || !Number.isFinite(number)) throw new Error(`${column.name} takes a number`);
    return number;
  }
  return text;
}

/// To change `row`, or to add one if it is `null`.
function rowForm(about: Table, key: string[], row: Row | null, status: HTMLElement, close: () => void): Node {
  const fields = about.columns.map((column, index) => {
    const id = `column-${index}`;
    const value = row?.[column.name];
    const isKey = key.includes(column.name);
    const fixed = (row !== null && isKey) || isBytes(value) || column.type.toUpperCase().includes("BLOB");
    const text = value === null || value === undefined || isBytes(value) ? "" : String(value);
    const long = text.length > 60 || text.includes("\n");
    const input = long ? h("textarea", { id, rows: 4, readonly: fixed }) : h("input", { id, readonly: fixed });
    input.value = isBytes(value) ? valueText(value) : text;
    const empty = h("input", { type: "checkbox", id: `${id}-null`, checked: row !== null && value === null, disabled: fixed || column.notNull });
    const hint = row === null && !column.notNull ? "Leave it blank for its default" : row === null && column.default !== null ? `Blank gives ${column.default}` : "";
    return {
      column,
      fixed,
      before: value,
      read: (): unknown => (input.value === "" && row === null && !empty.checked ? undefined : parse(column, input.value, empty.checked)),
      node: h(
        "p",
        { class: "field" },
        h("label", { for: id }, column.name, h("small", { class: "hint" }, ` ${column.type || "any type"}${isKey ? ", key" : ""}`)),
        input,
        !column.notNull && !fixed && h("span", { class: "check" }, empty, h("label", { for: `${id}-null` }, "NULL")),
        hint && h("small", { class: "hint" }, hint),
      ),
    };
  });
  const save = h("button", { class: "primary" }, row ? "Save" : "Add");
  const form = h(
    "form",
    { class: "call box" },
    h("h3", {}, row ? `Change the row ${key.map((name) => `${name} ${valueText(row[name])}`).join(", ")}` : `Add a row to ${about.name}`),
    fields.map((one) => one.node),
    h("p", {}, save, " ", h("button", { type: "button", onclick: close }, "Cancel")),
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const after: Row = {};
    try {
      for (const one of fields) {
        if (one.fixed) continue;
        const value = one.read();
        if (value === undefined) continue;
        if (row && JSON.stringify(value) === JSON.stringify(one.before)) continue;
        after[one.column.name] = value;
      }
    } catch (error) {
      tell(status, (error as Error).message, true);
      return;
    }
    if (!Object.keys(after).length) {
      tell(status, row ? "Nothing changed." : "Give at least one value.", true);
      return;
    }
    save.disabled = true;
    try {
      const body = row
        ? { table: about.name, key: Object.fromEntries(key.map((name) => [name, row[name]])), before: row, after }
        : { table: about.name, after };
      const what = row ? `Change ${Object.keys(after).join(", ")} of this row in ${about.name}` : `Add a row to ${about.name}`;
      const done = await change(row ? "/api/data/update" : "/api/data/insert", body, what);
      if (done) navigate(location.pathname + location.search);
    } catch (error) {
      tell(status, error instanceof ApiError ? error.message : problem(error), true);
    } finally {
      save.disabled = false;
    }
  });
  return form;
}
