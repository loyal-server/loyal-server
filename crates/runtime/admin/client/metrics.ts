// For each endpoint, page and the files: calls, errors and how long they took.
import { get } from "./api.ts";
import { h, nodes } from "./dom.ts";
import { bytes, count, milliseconds, sinceSelect, table } from "./format.ts";
import { link, navigate, withQuery } from "./router.ts";

interface Row {
  kind: string;
  name: string;
  calls: number;
  errors: number;
  refused: number;
  limits: number;
  p50Ms: number | null;
  p95Ms: number | null;
  p99Ms: number | null;
  waitedMs: number;
  writingMs: number;
  memoryBytes: number;
}

function name(row: Row): Node | string {
  if (row.kind === "file") return row.name === "views" ? "(page views)" : "(files)";
  if (row.kind === "page" && !row.name) return "(pages that are not there)";
  if (row.kind === "endpoint") return link(withQuery("/logs", { endpoint: row.name }), row.name);
  return row.name;
}

export async function metrics(): Promise<Node[]> {
  const query = new URLSearchParams(location.search);
  const chosen = query.get("since") || "1h";
  const found = await get<{ rows: Row[]; dropped: number }>(withQuery("/api/stats", { since: chosen }));
  const since = sinceSelect("since", chosen, false);
  since.addEventListener("change", () => navigate(withQuery("/metrics", { since: since.value })));
  const endpoint = (row: Row, value: string) => (row.kind === "endpoint" ? value : "–");
  const rows = found.rows.map((row) =>
    h(
      "tr",
      { class: row.errors ? "bad" : null },
      h("th", { scope: "row" }, name(row)),
      [
        count(row.calls),
        count(row.errors),
        count(row.refused),
        count(row.limits),
        milliseconds(row.p50Ms),
        milliseconds(row.p95Ms),
        milliseconds(row.p99Ms),
        endpoint(row, milliseconds(row.waitedMs)),
        endpoint(row, milliseconds(row.writingMs)),
        bytes(row.memoryBytes),
      ].map((value) => h("td", { class: "number" }, value)),
    ),
  );
  const head = ["What", "Calls", "Errors", "Refused", "Limits", "p50", "p95", "p99", "Waited", "Writes", "Memory"];
  return nodes(
    h("p", { class: "filters" }, h("label", { for: "since" }, "Since"), since),
    rows.length
      ? h("div", { class: "wide" }, table("Each endpoint", head, rows, [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]))
      : h("p", {}, "Nothing happened in this time."),
    h(
      "p",
      { class: "hint" },
      "Errors have a status of 500 or more, refused ones 400 to 499. Waited is the average wait for a worker, writes the average time of database writes, memory the most a worker had.",
    ),
    found.dropped ? h("p", { class: "bad" }, `${count(found.dropped)} entries could not be recorded.`) : null,
  );
}
