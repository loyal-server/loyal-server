// Requests and log lines, newest first, and one request with all of its lines.
import { get } from "./api.ts";
import { lookQuery } from "./datatable.ts";
import { h, nodes } from "./dom.ts";
import { bytes, count, milliseconds, sinceSelect, table, time } from "./format.ts";
import { link, navigate, withQuery } from "./router.ts";

interface Line {
  time: string;
  level: string;
  request?: string;
  endpoint?: string;
  message: string;
}

interface Recorded {
  request: string;
  time: string;
  kind?: string;
  name?: string;
  method?: string;
  status?: number;
  error?: string;
  tookMs?: number;
  waitedMs?: number;
  writingMs?: number;
  memoryBytes?: number;
  bytesIn?: number;
  bytesOut?: number;
  user?: string;
  way?: string;
  proxyId?: string;
  lines: Line[];
}

type Entry = Recorded | Line;

const isRequest = (entry: Entry): entry is Recorded => "lines" in entry;

function lineText(line: Line): Node {
  const level = line.level === "info" ? null : h("span", { class: `level ${line.level}` }, `${line.level}: `);
  return h("pre", { class: "line" }, level, line.message);
}

function filters(query: URLSearchParams): Node {
  const endpoint = h("input", { id: "endpoint", name: "endpoint", value: query.get("endpoint") ?? "" });
  const errors = h("input", { id: "errors", name: "errors", type: "checkbox", checked: query.get("errors") === "1" });
  const since = sinceSelect("since", query.get("since") ?? "", true);
  const request = h("input", { id: "request", name: "request", value: "", spellcheck: "false" });
  const form = h(
    "form",
    { class: "filters", role: "search", "aria-label": "Filter requests" },
    h("p", {}, h("label", { for: "endpoint" }, "Endpoint"), endpoint),
    h("p", {}, h("label", { for: "since" }, "Since"), since),
    h("p", { class: "check" }, errors, h("label", { for: "errors" }, "Only errors")),
    h("p", {}, h("button", {}, "Show")),
  );
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    navigate(
      withQuery("/logs", {
        endpoint: endpoint.value.trim(),
        since: since.value,
        errors: errors.checked ? "1" : "",
      }),
    );
  });
  const find = h(
    "form",
    { class: "filters", role: "search", "aria-label": "Find a request" },
    h("p", {}, h("label", { for: "request" }, "Request ID"), request),
    h("p", {}, h("button", {}, "Find")),
  );
  find.addEventListener("submit", (event) => {
    event.preventDefault();
    if (request.value.trim()) navigate(withQuery("/logs", { request: request.value.trim() }));
  });
  return h("div", { class: "filter-forms" }, form, find);
}

function row(entry: Entry): Node[] {
  if (!isRequest(entry)) {
    return nodes(
      h(
        "tr",
        {},
        h("td", {}, time(entry.time)),
        h("td", {}, entry.request ? link(withQuery("/logs", { request: entry.request }), entry.request) : "–"),
        h("td", { colspan: 4 }, lineText(entry)),
      ),
    );
  }
  const failed = (entry.status ?? 0) >= 500;
  const rows: Node[] = [
    h(
      "tr",
      { class: failed ? "bad" : null },
      h("td", {}, time(entry.time)),
      h("td", {}, link(withQuery("/logs", { request: entry.request }), entry.request)),
      h("td", {}, `${entry.method ?? ""} ${entry.name ?? ""}`),
      h("td", { class: "number" }, String(entry.status ?? "–"), entry.error ? ` ${entry.error}` : ""),
      h("td", { class: "number" }, milliseconds(entry.tookMs)),
      h("td", {}, entry.user ? `${entry.user}${entry.way ? ` (${entry.way})` : ""}` : "–"),
    ),
  ];
  if (entry.lines.length) {
    rows.push(h("tr", { class: "lines" }, h("td", {}, ""), h("td", { colspan: 5 }, entry.lines.map(lineText))));
  }
  return rows;
}

function one(entry: Recorded): Node[] {
  const facts: [string, string | undefined][] = [
    ["Time", time(entry.time)],
    ["What", entry.name ? `${entry.method} ${entry.name} (${entry.kind})` : undefined],
    ["Status", entry.status ? `${entry.status}${entry.error ? ` ${entry.error}` : ""}` : undefined],
    ["Took", entry.tookMs === undefined ? undefined : milliseconds(entry.tookMs)],
    ["Waited for a worker", entry.waitedMs === undefined ? undefined : milliseconds(entry.waitedMs)],
    ["Database writes", entry.writingMs === undefined ? undefined : milliseconds(entry.writingMs)],
    ["Worker's memory", entry.memoryBytes === undefined ? undefined : bytes(entry.memoryBytes)],
    ["Bytes in", entry.bytesIn === undefined ? undefined : count(entry.bytesIn)],
    ["Bytes out", entry.bytesOut === undefined ? undefined : count(entry.bytesOut)],
    ["User", entry.user ? `${entry.user}${entry.way ? ` (${entry.way})` : ""}` : undefined],
    ["Proxy's ID", entry.proxyId],
  ];
  const shown = facts.filter((fact): fact is [string, string] => fact[1] !== undefined);
  return nodes(
    h("p", {}, link("/logs", "All requests")),
    h("h2", {}, `Request ${entry.request}`),
    entry.name ? null : h("p", {}, "The request itself was not recorded, only its lines."),
    h(
      "dl",
      { class: "facts" },
      shown.map(([name, value]) => [h("dt", {}, name), h("dd", {}, value)]),
    ),
    h("h3", {}, "Lines"),
    entry.lines.length ? h("div", { class: "box" }, entry.lines.map(lineText)) : h("p", {}, "None."),
  );
}

export async function logs(): Promise<Node[]> {
  const query = new URLSearchParams(location.search);
  const asked = Object.fromEntries(query);
  if (asked.request) {
    const found = await get<{ entries: Entry[] }>(withQuery("/api/logs", asked));
    const [entry] = found.entries;
    return isRequest(entry) ? one(entry) : [h("p", {}, "No such request was recorded.")];
  }
  type Page = { entries: Entry[]; dropped?: number; more: boolean };
  const page = (more: Record<string, string>) => get<Page>(withQuery("/api/logs", { ...asked, page: "0", ...more }));
  const found = await page({});
  const results = found.entries.length
    ? table("Requests and lines, the newest first", ["Time", "Request", "What", "Status", "Took", "User"], found.entries.flatMap(row), [3, 4], {
        keys: [{ sort: "time" }, null, { sort: "endpoint", filter: "endpoint" }, { sort: "status", filter: "status" }, { sort: "took" }, { filter: "user" }],
        more: found.more,
        load: async (look) => {
          const next = await page(lookQuery(look));
          return { rows: next.entries.flatMap(row), more: next.more };
        },
      })
    : h("p", {}, "Nothing was recorded that matches.");
  return nodes(
    filters(query),
    found.dropped ? h("p", { class: "bad" }, `${count(found.dropped)} entries could not be recorded.`) : null,
    results,
  );
}
