// Rules over the metrics, and when each fired. The server checks them each
// minute, whether this is open or not, and sends nothing anywhere.
import { get } from "./api.ts";
import { change, may, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table } from "./format.ts";
import { problem } from "./passkeys.ts";

/// Each metric: its name, and the unit of its numbers.
const METRICS = [
  ["error_share", "Error share", "%"],
  ["errors", "Errors", ""],
  ["calls", "Calls", ""],
  ["refused", "Refused calls", ""],
  ["limits", "Limits hit", ""],
  ["p95", "Response time, 95th percentile", " ms"],
] as const;
const WINDOWS = [
  [5, "5 minutes"],
  [15, "15 minutes"],
  [60, "1 hour"],
] as const;

interface Alert {
  rule: string;
  name: string;
  startedMs: number;
  endedMs: number | null;
  worst: number;
}

interface Rule {
  id: string;
  name: string;
  metric: string;
  endpoint: string | null;
  minutes: number;
  below: boolean;
  number: number;
  paused: boolean;
  gone: boolean;
  firing: Alert | null;
}

interface Found {
  rules: Rule[];
  history: Alert[];
  endpoints: string[];
}

/// Puts the number of firing rules beside Alerts in the menu.
export function count(firing: number): void {
  const link = document.querySelector('nav a[href="/alerts"]');
  if (link) link.textContent = firing ? `Alerts (${firing})` : "Alerts";
}

const metric = (name: string) => METRICS.find(([value]) => value === name);

function value(rule: Rule | undefined, number: number): string {
  return `${Math.round(number * 10) / 10}${rule ? (metric(rule.metric)?.[2] ?? "") : ""}`;
}

/// Such as "Error share above 5% in 5 minutes, all endpoints".
function condition(rule: Rule): string {
  const window = WINDOWS.find(([minutes]) => minutes === rule.minutes)?.[1] ?? `${rule.minutes} minutes`;
  return `${metric(rule.metric)?.[1]} ${rule.below ? "below" : "above"} ${value(rule, rule.number)} in ${window}, ${rule.endpoint ?? "all endpoints"}`;
}

const when = (ms: number) => `${new Date(ms).toISOString().slice(0, 16).replace("T", " ")} UTC`;

/// What a rule is now.
function now(rule: Rule): Node | string {
  if (rule.paused) return "Paused";
  if (rule.gone) return "Its endpoint is gone, so it does not fire";
  if (!rule.firing) return "Quiet";
  return h("strong", { class: "bad" }, `Firing since ${when(rule.firing.startedMs)}, at ${value(rule, rule.firing.worst)}`);
}

export async function alerts(): Promise<Node[]> {
  let found = await get<Found>("/api/alerts");
  const canChange = may("admin");
  const status = said();
  const rulesPlace = h("div", {});
  const formPlace = h("section", {});
  const historyPlace = h("section", {});

  const act = async (path: string, body: Record<string, unknown>, what: string): Promise<boolean> => {
    try {
      const done = await change<{ done: string }>(path, body, what);
      if (!done) return false;
      tell(status, done.done);
      found = await get<Found>("/api/alerts");
      count(found.rules.filter((rule) => rule.firing).length);
      show();
      return true;
    } catch (error) {
      tell(status, problem(error), true);
      return false;
    }
  };

  /// What the API takes of a rule.
  const given = ({ id, name, metric, endpoint, minutes, below, number, paused }: Rule) => ({ id, name, metric, endpoint, minutes, below, number, paused });

  const form = (rule: Rule | null) => {
    const select = (id: string, options: (readonly [string, string])[], chosen: string) =>
      h("select", { id }, options.map(([value, text]) => h("option", { value, selected: value === chosen }, text)));
    const name = h("input", { id: "alert-name", value: rule?.name ?? "", required: true, maxlength: 60 });
    const what = select("alert-metric", METRICS.map(([value, text]) => [value, text] as const), rule?.metric ?? "error_share");
    const names = [...found.endpoints];
    if (rule?.endpoint && !names.includes(rule.endpoint)) names.push(rule.endpoint);
    const endpoint = select("alert-endpoint", [["", "All endpoints"], ...names.map((one) => [one, one] as const)], rule?.endpoint ?? "");
    const window = select("alert-window", WINDOWS.map(([minutes, text]) => [String(minutes), text] as const), String(rule?.minutes ?? 5));
    const side = select("alert-side", [["above", "above"], ["below", "below"]], rule?.below ? "below" : "above");
    const number = h("input", { id: "alert-number", type: "number", min: 0, step: "any", value: rule ? String(rule.number) : "", required: true });
    const cancel = rule ? h("button", { type: "button" }, "Cancel") : null;
    cancel?.addEventListener("click", () => fill(formPlace, form(null)));
    const element = h(
      "form",
      { class: "stack", "aria-label": rule ? `Change ${rule.name}` : "Add a rule" },
      h("h2", {}, rule ? `Change ${rule.name}` : "Add a rule"),
      h("label", { for: "alert-name" }, "Name"),
      name,
      h("label", { for: "alert-metric" }, "Fire when"),
      what,
      h("label", { for: "alert-endpoint" }, "Of"),
      endpoint,
      h("label", { for: "alert-side" }, "Is"),
      side,
      h("label", { for: "alert-number" }, "The number (percent for a share, milliseconds for a time)"),
      number,
      h("label", { for: "alert-window" }, "Over the last"),
      window,
      h("small", {}, "A share or a time needs at least 20 calls in that time."),
      h("p", {}, h("button", { class: "primary" }, rule ? "Save the rule" : "Add the rule"), " ", cancel),
    );
    element.addEventListener("submit", async (event) => {
      event.preventDefault();
      const body = {
        ...(rule ? { id: rule.id } : {}),
        name: name.value,
        metric: what.value,
        endpoint: endpoint.value || null,
        minutes: Number(window.value),
        below: side.value === "below",
        number: Number(number.value),
        paused: rule?.paused ?? false,
      };
      const saved = await act(rule ? "/api/alerts/change" : "/api/alerts/add", body, rule ? `Change the rule ${rule.name}` : `Add the rule ${body.name}`);
      if (saved) fill(formPlace, form(null));
    });
    return element;
  };

  const show = () => {
    const rows = found.rules.map((rule) => {
      const button = (label: string, run: () => void) => {
        const one = h("button", { type: "button", class: "small", "aria-label": `${label} ${rule.name}` }, label);
        one.addEventListener("click", run);
        return one;
      };
      return h(
        "tr",
        {},
        h("th", { scope: "row" }, rule.name),
        h("td", {}, condition(rule)),
        h("td", {}, now(rule)),
        canChange
          ? h(
              "td",
              { class: "actions" },
              button("Edit", () => {
                fill(formPlace, form(rule));
                formPlace.querySelector<HTMLElement>("input")?.focus();
              }),
              button(rule.paused ? "Resume" : "Pause", () =>
                act("/api/alerts/change", { ...given(rule), paused: !rule.paused }, `${rule.paused ? "Resume" : "Pause"} the rule ${rule.name}`),
              ),
              button("Remove", () => act("/api/alerts/remove", { id: rule.id }, `Remove the rule ${rule.name}`)),
            )
          : null,
      );
    });
    fill(
      rulesPlace,
      rows.length
        ? h("div", { class: "wide" }, table("Rules", canChange ? ["Name", "Fires when", "Now", "Change"] : ["Name", "Fires when", "Now"], rows))
        : h("p", {}, "There are no rules yet."),
    );
    // Without anything that fired, there is nothing to say.
    historyPlace.hidden = !found.history.length;
    fill(
      historyPlace,
      h("h2", {}, "What fired"),
      found.history.length
        ? h(
            "div",
            { class: "wide" },
            table(
              "What fired",
              ["Rule", "From", "To", "Furthest value"],
              found.history.map((alert) =>
                h(
                  "tr",
                  {},
                  h("th", { scope: "row" }, alert.name),
                  h("td", {}, when(alert.startedMs)),
                  h("td", {}, alert.endedMs === null ? "Still firing" : when(alert.endedMs)),
                  h("td", { class: "number" }, value(found.rules.find((rule) => rule.id === alert.rule), alert.worst)),
                ),
              ),
              [3],
            ),
          )
        : null,
    );
  };
  show();
  if (canChange) fill(formPlace, form(null));
  count(found.rules.filter((rule) => rule.firing).length);

  return nodes(
    status,
    h("p", { class: "hint" }, "The server checks each rule once a minute. A firing alert shows here, on the Overview and in the server's log."),
    h("h2", {}, "Rules"),
    rulesPlace,
    canChange ? formPlace : null,
    historyPlace,
  );
}
