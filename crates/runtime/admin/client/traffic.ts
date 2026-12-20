// The charts of calls over a time, for all endpoints or one.
import { chart } from "./chart.ts";
import { count, milliseconds, sinceSelect } from "./format.ts";

export interface Step {
  startMs: number;
  calls: number;
  errors: number;
  refused: number;
  p50Ms: number | null;
  p95Ms: number | null;
}

/// The times that can be shown.
export const TIMES = ["1h", "24h", "7d", "30d"];

/// What the address asks for, or the last hour.
export function chosenTime(): string {
  const asked = new URLSearchParams(location.search).get("since") ?? "";
  return TIMES.includes(asked) ? asked : "1h";
}

export function timeSelect(since: string, chosen: (since: string) => void): HTMLSelectElement {
  const select = sinceSelect("since", since, false);
  for (const option of [...select.options]) if (!TIMES.includes(option.value)) option.remove();
  select.addEventListener("change", () => chosen(select.value));
  return select;
}

/// A card for each chart. A chart of nothing is left out.
export function trafficCharts(series: Step[], timeTitle: string): HTMLElement[] {
  const times = series.map((step) => step.startMs);
  const of = (read: (step: Step) => number | null) => series.map(read);
  const drawn = (id: string, what: Parameters<typeof chart>[1]) => {
    if (!what.series.some((one) => one.values.some((value) => value))) return null;
    const made = chart(id, what) as HTMLElement;
    made.classList.add("card");
    return made;
  };
  return [
    drawn("calls", { title: "Calls", form: "columns", times, show: count, series: [{ name: "Calls", kind: "calls", values: of((step) => step.calls) }] }),
    drawn("failures", {
      title: "Errors and refused calls",
      form: "columns",
      times,
      show: count,
      series: [
        { name: "Errors", kind: "errors", values: of((step) => step.errors) },
        { name: "Refused", kind: "refused", values: of((step) => step.refused) },
      ],
    }),
    drawn("times", {
      title: timeTitle,
      form: "lines",
      times,
      show: milliseconds,
      series: [
        { name: "Median", kind: "median", values: of((step) => step.p50Ms) },
        { name: "95th percentile", kind: "slow", values: of((step) => step.p95Ms) },
      ],
    }),
  ].filter((one): one is HTMLElement => one !== null);
}
