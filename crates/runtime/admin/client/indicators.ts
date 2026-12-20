// The app's key metrics and its funnel, on the Overview. Which they are comes from
// the app and the Settings screen; nothing here knows what they mean.
import { get } from "./api.ts";
import { chart } from "./chart.ts";
import { h } from "./dom.ts";
import { count, table } from "./format.ts";
import { withQuery } from "./router.ts";

interface Total {
  count: number;
  total: number;
}

interface Kpi {
  name: string;
  description: string;
  money: boolean;
  lastHour: Total;
  all: Total;
  series: (Total & { startMs: number })[];
  labels: { by: string; values: (Total & { value: string })[] }[];
}

export interface Report {
  currency: string;
  hours: number;
  recentMs: number;
  kpis: Kpi[];
  funnel: { step: string; title: string; count: number }[];
}

export async function report(since: string, background: boolean): Promise<Report | null> {
  return get<Report>(withQuery("/api/kpis/report", { since }), background).catch(() => null);
}

/// An amount of money, stored in the currency's smallest unit, or a count.
function shown(kpi: Kpi, value: number, currency: string): string {
  if (!kpi.money || !currency) return count(value);
  try {
    const format = new Intl.NumberFormat("en", { style: "currency", currency });
    // Such as 2 places for EUR and none for JPY.
    return format.format(value / 10 ** (format.resolvedOptions().maximumFractionDigits ?? 2));
  } catch {
    return `${count(value)} ${currency}`;
  }
}

const span = (hours: number) => (hours <= 24 ? `${hours} hours` : `${hours / 24} days`);

/// The KPIs in about the last hour, for the card of the last hour.
export function recent(found: Report): Node | null {
  if (!found.kpis.length) return null;
  const from = new Date(found.recentMs).toISOString().slice(11, 16);
  return h(
    "div",
    {},
    h("h3", {}, `Key metrics since ${from} UTC`),
    h(
      "ul",
      { class: "numbers" },
      found.kpis.map((kpi) => h("li", {}, h("strong", {}, shown(kpi, kpi.lastHour.total, found.currency)), ` ${kpi.description}`)),
    ),
  );
}

function funnel(found: Report): Node | null {
  if (!found.funnel.length) return null;
  const first = found.funnel[0]!.count;
  // A step after none has nothing to be a share of.
  const share = (part: number, of: number, what: string) => (of ? `, ${((part / of) * 100).toFixed(1)}% of ${what}` : "");
  const most = Math.max(1, ...found.funnel.map((step) => step.count));
  return h(
    "section",
    { class: "card row" },
    h("h2", {}, `Funnel, the last ${span(found.hours)}`),
    h("p", { class: "hint" }, "Counts of each step are compared. Nobody is followed from one to the next."),
    h(
      "ol",
      { class: "funnel" },
      found.funnel.map((step, at) => {
        const bar = h("span", { class: "bar", "aria-hidden": "true" });
        bar.style.width = `${(step.count / most) * 100}%`;
        const compared = at ? share(step.count, found.funnel[at - 1]!.count, "the step before") + share(step.count, first, "the first") : "";
        return h("li", {}, h("strong", {}, step.title), `: ${count(step.count)}${compared}`, h("span", { class: "track" }, bar));
      }),
    ),
  );
}

/// A card for each KPI's time, one for each of its labels, and the funnel.
export function indicators(found: Report): Node[] {
  const cards: (Node | null)[] = [funnel(found)];
  for (const kpi of found.kpis) {
    const show = (value: number) => shown(kpi, value, found.currency);
    if (kpi.series.some((step) => step.total)) {
      const made = chart(`kpi-${kpi.name}`, {
        title: `${kpi.description}, the last ${span(found.hours)}: ${show(kpi.all.total)}`,
        form: "columns",
        times: kpi.series.map((step) => step.startMs),
        show,
        series: [{ name: kpi.description, kind: "calls", values: kpi.series.map((step) => step.total) }],
      }) as HTMLElement;
      made.classList.add("card");
      cards.push(made);
    }
    for (const label of kpi.labels) {
      if (!label.values.length) continue;
      cards.push(
        h(
          "section",
          { class: "card" },
          h("h3", {}, `${kpi.description} by ${label.by}`),
          table(
            `${kpi.description} by ${label.by}`,
            [label.by, kpi.money ? "Amount" : "Total", "Times"],
            label.values.map((one) =>
              h("tr", {}, h("th", { scope: "row" }, one.value || "–"), h("td", { class: "number" }, show(one.total)), h("td", { class: "number" }, count(one.count))),
            ),
            [1, 2],
          ),
        ),
      );
    }
  }
  return cards.filter((card): card is Node => card !== null);
}
