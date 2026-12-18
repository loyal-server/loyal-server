// Who changed what: the operator, users their own accounts, and admins.
import { get } from "./api.ts";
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
  const found = await get<{ entries: Entry[] }>(withQuery("/api/audit", Object.fromEntries(query)));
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
  const rows = [...found.entries].reverse().map((entry) =>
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
    ),
  );
  return [
    form,
    rows.length
      ? h("div", { class: "wide" }, table("Changes, the newest first", ["Time", "Who", "Action", "About", "Detail", "Outcome", "Request"], rows))
      : h("p", {}, "Nothing was recorded that matches."),
  ];
}
