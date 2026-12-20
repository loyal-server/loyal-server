// Small charts over time, drawn as SVG with one axis each. Every value is also
// in a table below, so that nothing needs seeing or pointing to be read.
import { type Child, h } from "./dom.ts";
import { table } from "./format.ts";

export interface Series {
  name: string;
  /// Of the CSS rules that color it.
  kind: "calls" | "errors" | "refused" | "median" | "slow";
  /// One for each time. `null` where there was nothing to measure.
  values: (number | null)[];
}

export interface Chart {
  title: string;
  /// Columns on top of each other, or lines.
  form: "columns" | "lines";
  times: number[];
  series: Series[];
  show: (value: number) => string;
}

/// Until the chart knows how wide it is.
const WIDTH = 720;
const HEIGHT = 160;
/// Room for the numbers of the axis, and for the times below.
const LEFT = 64;
const TOP = 8;
const BOTTOM = 20;

function s(tag: string, props: Record<string, string | number> = {}, ...children: Child[]): SVGElement {
  const element = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(props)) element.setAttribute(name, String(value));
  // Lists of children can be nested, and some are left out.
  const all = (children as unknown[]).flat(Infinity) as Child[];
  element.append(...(all.filter((child) => child !== null && child !== undefined && child !== false) as (Node | string)[]));
  return element;
}

/// The next of 1, 2 and 5 times a power of ten, so that the axis reads well.
function round(value: number): number {
  if (value <= 0) return 1;
  const power = 10 ** Math.floor(Math.log10(value));
  return [1, 2, 5, 10].map((step) => step * power).find((one) => one >= value)!;
}

/// Such as "14:05", or "Dec 18 14:00" when the chart spans days.
function clock(ms: number, days: boolean): string {
  const date = new Date(ms);
  const time = date.toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  return days ? `${date.toLocaleDateString("en", { month: "short", day: "numeric" })} ${time}` : time;
}

export function chart(id: string, { title, form, times, series, show }: Chart): Node {
  const days = times[times.length - 1]! - times[0]! > 86_400_000;
  const stacked = form === "columns";
  const top = round(
    Math.max(
      0,
      ...times.map((_, at) =>
        stacked
          ? series.reduce((sum, one) => sum + (one.values[at] ?? 0), 0)
          : Math.max(0, ...series.map((one) => one.values[at] ?? 0)),
      ),
    ),
  );
  let width = WIDTH;
  let step = 0;
  const x = (at: number) => LEFT + at * step + step / 2;
  const y = (value: number) => TOP + (1 - value / top) * (HEIGHT - TOP - BOTTOM);
  const base = y(0);

  const cross = s("line", { class: "cross", x1: 0, x2: 0, y1: TOP, y2: base, visibility: "hidden" });
  const picture = s(
    "svg",
    {
      role: "img",
      tabindex: 0,
      "aria-label": `${title}, over time. Arrow keys read each time; the numbers are in the table below.`,
    },
  );
  const defs = s(
    "defs",
    {},
    s(
      "pattern",
      { id: `${id}-hatch`, width: 5, height: 5, patternUnits: "userSpaceOnUse", patternTransform: "rotate(45)" },
      s("line", { class: "hatch", x1: 1, x2: 1, y1: 0, y2: 5 }),
    ),
  );
  /// At the width that it has, so that its text is the size of the page's.
  const draw = (to: number) => {
    width = to;
    step = (width - LEFT) / times.length;
    const marks: SVGElement[] = [];
    if (stacked) {
      const wide = Math.min(24, Math.max(1, step - 2));
      times.forEach((_, at) => {
        let below = 0;
        for (const one of series) {
          const value = one.values[at] ?? 0;
          if (!value) continue;
          // At least a line, so that one call shows. A gap parts it from the one below.
          const height = Math.max(1.5, y(below) - y(below + value) - (below ? 2 : 0));
          const bottom = y(below) - (below ? 2 : 0);
          marks.push(s("rect", { class: `mark ${one.kind}`, x: x(at) - wide / 2, y: bottom - height, width: wide, height }));
          if (one.kind === "errors") {
            marks.push(s("rect", { fill: `url(#${id}-hatch)`, x: x(at) - wide / 2, y: bottom - height, width: wide, height }));
          }
          below += value;
        }
      });
    } else {
      for (const one of series) {
        let path = "";
        let drawing = false;
        one.values.forEach((value, at) => {
          if (value === null) {
            drawing = false;
            return;
          }
          path += `${drawing ? "L" : "M"}${x(at)} ${y(value)}`;
          // A time alone between gaps would otherwise not show.
          if (!drawing) path += "h0.01";
          drawing = true;
        });
        marks.push(s("path", { class: `line ${one.kind}`, d: path }));
      }
    }
    const axes = s(
      "g",
      {},
      [top, top / 2, 0].map((value) => [
        s("line", { class: "grid", x1: LEFT, x2: width, y1: y(value), y2: y(value) }),
        // Half a call is not a number that anyone counts.
        stacked && value % 1 ? null : s("text", { class: "axis", x: LEFT - 6, y: y(value) + 4, "text-anchor": "end" }, value ? show(value) : "0"),
      ]),
      [0, Math.floor(times.length / 2), times.length - 1].map((at, index) =>
        s(
          "text",
          { class: "axis", x: [LEFT, x(at), width][index]!, y: HEIGHT - 4, "text-anchor": ["start", "middle", "end"][index]! },
          clock(times[at]!, days),
        ),
      ),
    );
    picture.setAttribute("viewBox", `0 0 ${width} ${HEIGHT}`);
    cross.setAttribute("visibility", "hidden");
    picture.replaceChildren(defs, axes, ...marks, cross);
  };
  draw(WIDTH);
  new ResizeObserver(([entry]) => {
    const to = Math.round(entry!.contentRect.width);
    if (to > LEFT * 2 && to !== width) draw(to);
  }).observe(picture);

  const readout = h("p", { class: "readout", role: "status" });
  const words = (at: number) =>
    `${clock(times[at]!, days)}: ` +
    series.map((one) => `${one.name} ${one.values[at] === null ? "–" : show(one.values[at]!)}`).join(", ");
  let at = -1;
  const read = (next: number) => {
    at = Math.min(times.length - 1, Math.max(0, next));
    cross.setAttribute("x1", String(x(at)));
    cross.setAttribute("x2", String(x(at)));
    cross.setAttribute("visibility", "visible");
    readout.textContent = words(at);
  };
  const leave = () => {
    at = -1;
    cross.setAttribute("visibility", "hidden");
    readout.textContent = "";
  };
  picture.addEventListener("pointermove", (event) => {
    const box = picture.getBoundingClientRect();
    read(Math.floor(((event.clientX - box.left) * (width / box.width) - LEFT) / step));
  });
  picture.addEventListener("pointerleave", leave);
  picture.addEventListener("blur", leave);
  picture.addEventListener("keydown", (event) => {
    const moved = { ArrowLeft: at < 0 ? times.length - 1 : at - 1, ArrowRight: at + 1, Home: 0, End: times.length - 1 }[event.key];
    if (moved === undefined) return;
    event.preventDefault();
    read(moved);
  });

  const rows = times.map((time, at) =>
    h(
      "tr",
      {},
      h("th", { scope: "row" }, clock(time, days)),
      series.map((one) => h("td", { class: "number" }, one.values[at] === null ? "–" : show(one.values[at]!))),
    ),
  );
  return h(
    "section",
    { class: "chart" },
    h("h3", {}, title),
    series.length > 1 &&
      h("ul", { class: "legend" }, series.map((one) => h("li", {}, h("span", { class: `key ${one.kind}`, "aria-hidden": "true" }), one.name))),
    picture as unknown as Node,
    readout,
    h(
      "details",
      { "data-key": id },
      h("summary", {}, `The numbers: ${title.toLowerCase()}`),
      table(title, ["Time", ...series.map((one) => one.name)], rows, series.map((_, index) => index + 1)),
    ),
  );
}
