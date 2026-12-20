// Which of the app's metrics are key ones, the funnel's steps, and the currency.
// The app declares the metrics; here an admin chooses among them.
import { get } from "./api.ts";
import { change, may, said, tell } from "./change.ts";
import { fill, h } from "./dom.ts";
import { problem } from "./passkeys.ts";

const PAGE_VIEWS = "page views";

interface Metric {
  name: string;
  description: string;
  money: boolean;
  page: boolean;
}

interface Found {
  metrics: Metric[];
  chosen: { kpis: string[]; funnel: string[]; currency: string };
}

/// Such as "Spent" for total_spend, and the name of what has no description.
const title = (found: Found, name: string) => (name === PAGE_VIEWS ? "Page views" : (found.metrics.find((one) => one.name === name)?.description ?? name));

/// Nothing for an app without metrics.
export async function kpis(): Promise<Node | null> {
  const found = await get<Found>("/api/kpis").catch(() => null);
  if (!found?.metrics.length) return null;
  const canChange = may("admin");
  const status = said();
  const chosen = structuredClone(found.chosen);

  const marks = h(
    "fieldset",
    {},
    h("legend", {}, "Key performance indicators"),
    found.metrics.map((metric) => {
      const id = `kpi-${metric.name}`;
      const box = h("input", { id, type: "checkbox", checked: chosen.kpis.includes(metric.name), disabled: !canChange });
      box.addEventListener("change", () => {
        chosen.kpis = chosen.kpis.filter((name) => name !== metric.name);
        if (box.checked) chosen.kpis.push(metric.name);
      });
      const kind = [metric.money ? "money" : "", metric.page ? "from pages" : ""].filter(Boolean).join(", ");
      return h("p", { class: "check" }, box, h("label", { for: id }, metric.description, " ", h("code", {}, metric.name), kind ? ` (${kind})` : ""));
    }),
  );

  const steps = h("ol", { class: "funnel-steps" });
  const add = h("select", { id: "funnel-add" });
  const drawSteps = () => {
    const move = (at: number, by: number) => {
      const [step] = chosen.funnel.splice(at, 1);
      chosen.funnel.splice(at + by, 0, step!);
      drawSteps();
    };
    fill(
      steps,
      chosen.funnel.map((step, at) => {
        const button = (label: string, run: () => void, off: boolean) => {
          const one = h("button", { type: "button", class: "small", "aria-label": `${label}: ${title(found, step)}` }, label);
          one.disabled = off;
          one.addEventListener("click", run);
          return one;
        };
        return h(
          "li",
          {},
          h("span", {}, title(found, step)),
          canChange
            ? [
                " ",
                button("Up", () => move(at, -1), at === 0),
                " ",
                button("Down", () => move(at, 1), at === chosen.funnel.length - 1),
                " ",
                button("Remove", () => {
                  chosen.funnel.splice(at, 1);
                  drawSteps();
                }, false),
              ]
            : null,
        );
      }),
    );
    const left = [PAGE_VIEWS, ...found.metrics.map((one) => one.name)].filter((name) => !chosen.funnel.includes(name));
    fill(add, h("option", { value: "" }, "Choose a step to add"), left.map((name) => h("option", { value: name }, title(found, name))));
  };
  add.addEventListener("change", () => {
    if (add.value) chosen.funnel.push(add.value);
    drawSteps();
    add.focus();
  });
  drawSteps();

  const currency = h("input", { id: "currency", value: chosen.currency, list: "currencies", size: 5, maxlength: 3, disabled: !canChange, autocomplete: "off" });
  const codes = ["AUD", "BRL", "CAD", "CHF", "CNY", "DKK", "EUR", "GBP", "HKD", "INR", "JPY", "KRW", "MXN", "NOK", "NZD", "PLN", "SEK", "SGD", "USD", "ZAR"];

  const form = h(
    "form",
    { class: "stack", "aria-label": "Key performance indicators" },
    marks,
    h("h3", {}, "Funnel"),
    h("p", { class: "hint" }, "Steps in the order that visitors take them. Their counts are compared; nobody is followed from one to the next."),
    steps,
    canChange ? h("p", { class: "copy-row" }, h("label", { for: "funnel-add" }, "Add a step"), add) : null,
    h("p", { class: "copy-row" }, h("label", { for: "currency" }, "Currency of money, such as EUR"), currency),
    h("datalist", { id: "currencies" }, codes.map((code) => h("option", { value: code }))),
    canChange ? h("p", {}, h("button", { class: "primary" }, "Save the KPIs")) : null,
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    try {
      const done = await change<{ done: string }>("/api/kpis/save", { kpis: chosen.kpis, funnel: chosen.funnel, currency: currency.value }, "Change the KPIs");
      if (!done) return;
      currency.value = currency.value.trim().toUpperCase();
      tell(status, done.done);
    } catch (error) {
      tell(status, problem(error), true);
    }
  });
  return h("section", {}, h("h2", {}, "KPIs"), status, form);
}
