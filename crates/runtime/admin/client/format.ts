// How numbers and times read.
import { h } from "./dom.ts";

/// Such as 2026-12-18 09:30:12 UTC, from the ISO time the server sends.
export function time(iso: string): string {
  return `${iso.slice(0, 10)} ${iso.slice(11, 19)} UTC`;
}

export function milliseconds(value: number | null | undefined): string {
  if (value === null || value === undefined) return "–";
  if (value < 1) return `${value.toFixed(2)} ms`;
  if (value < 100) return `${value.toFixed(1)} ms`;
  if (value < 1000) return `${Math.round(value)} ms`;
  return `${(value / 1000).toFixed(1)} s`;
}

export function bytes(value: number | null | undefined): string {
  if (!value) return "–";
  if (value < 1024) return `${value} B`;
  if (value < 1048576) return `${(value / 1024).toFixed(1)} kB`;
  if (value < 1073741824) return `${(value / 1048576).toFixed(1)} MB`;
  return `${(value / 1073741824).toFixed(2)} GB`;
}

export function count(value: number): string {
  return value.toLocaleString("en");
}

/// Such as "3 days 4 hours".
export function span(ms: number): string {
  const minutes = Math.floor(ms / 60000);
  const parts: [number, string][] = [
    [Math.floor(minutes / 1440), "day"],
    [Math.floor(minutes / 60) % 24, "hour"],
    [minutes % 60, "minute"],
  ];
  const shown = parts.filter(([number]) => number > 0).slice(0, 2);
  if (!shown.length) return "less than a minute";
  return shown.map(([number, unit]) => `${number} ${unit}${number === 1 ? "" : "s"}`).join(" ");
}

/// Choices for how far back to look.
export const SINCE = [
  ["15m", "15 minutes"],
  ["1h", "1 hour"],
  ["12h", "12 hours"],
  ["24h", "24 hours"],
  ["7d", "7 days"],
  ["30d", "30 days"],
  ["90d", "90 days"],
] as const;

export function sinceSelect(id: string, chosen: string, anyTime: boolean): HTMLSelectElement {
  const options = SINCE.map(([value, text]) => h("option", { value, selected: value === chosen }, text));
  return h(
    "select",
    { id, name: "since" },
    anyTime && h("option", { value: "", selected: chosen === "" }, "Any time"),
    options,
  );
}

/// A table with a caption, and headers for its columns.
export function table(caption: string, head: string[], rows: Node[], numeric: number[] = []): HTMLTableElement {
  return h(
    "table",
    {},
    h("caption", { class: "hidden" }, caption),
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        head.map((name, index) => h("th", { scope: "col", class: numeric.includes(index) ? "number" : null }, name)),
      ),
    ),
    h("tbody", {}, rows),
  );
}
