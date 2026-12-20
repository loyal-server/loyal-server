// Who changed what: the operator, users their own accounts, and admins.
import { get } from "./api.ts";
import { lookQuery } from "./datatable.ts";
import { h } from "./dom.ts";
import { sinceSelect, table, time } from "./format.ts";
import { link, navigate, withQuery } from "./router.ts";

interface Entry {
  time: string;
  actor: { kind: string; id: string; shown: string };
  action: string;
  outcome: string;
  subject?: string;
  subjectShown?: string;
  detail?: string;
  request?: string;
}

export async function audit(): Promise<Node[]> {
  const query = new URLSearchParams(location.search);
  type Page = { entries: Entry[]; more: boolean };
  const page = (more: Record<string, string>) => get<Page>(withQuery("/api/audit", { ...Object.fromEntries(query), page: "0", ...more }));
  const found = await page({});
  const user = h("input", { id: "user", name: "user", value: query.get("user") ?? "", spellcheck: "false" });
  const since = sinceSelect("since", query.get("since") ?? "", true);
  const form = h(
    "form",
    { class: "filters", role: "search", "aria-label": "Filter entries" },
    h("p", {}, h("label", { for: "user" }, "User or admin"), user),
    h("p", {}, h("label", { for: "since" }, "Since"), since),
    h("p", {}, h("button", {}, "Show")),
  );
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    navigate(withQuery("/audit", { user: user.value.trim(), since: since.value }));
  });
  const row = (entry: Entry) =>
    h(
      "tr",
      { class: entry.outcome === "done" ? null : "bad" },
      h("td", {}, time(entry.time)),
      h("td", {}, entry.actor.shown),
      h("td", {}, entry.action),
      h("td", {}, entry.subjectShown ?? entry.subject ?? "–"),
      h("td", {}, entry.detail ?? "–"),
      h("td", {}, entry.outcome),
      h("td", {}, entry.request ? link(withQuery("/logs", { request: entry.request }), entry.request) : "–"),
    );
  const rows = found.entries.map(row);
  return [
    form,
    rows.length
      ? h("div", { class: "wide" }, table("Changes, the newest first", ["Time", "Who", "Action", "About", "Detail", "Outcome", "Request"], rows, [], {
            keys: [{ sort: "time" }, { filter: "who" }, { sort: "action", filter: "action" }, { filter: "about" }, { filter: "detail" }, { filter: "outcome" }, null],
            more: found.more,
            load: async (look) => {
              const next = await page(lookQuery(look));
              return { rows: next.entries.map(row), more: next.more };
            },
          }))
      : h("p", {}, "Nothing was recorded that matches."),
  ];
}
