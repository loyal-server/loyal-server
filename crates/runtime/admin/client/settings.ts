// The app's settings and features, which change while it runs, and carrying
// them to another environment.
import { get, post } from "./api.ts";
import { change, copyable, may, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table } from "./format.ts";
import { kpis } from "./kpis.ts";
import { problem } from "./passkeys.ts";

interface Setting {
  name: string;
  value: unknown;
  default: unknown;
  isDefault: boolean;
  description: string | null;
  schema: { type?: string | string[]; enum?: unknown[] };
}

interface Feature {
  name: string;
  description: string;
  state: string;
  typed: string;
}

interface Described {
  settings: Setting[];
  features: Feature[];
  roles: string[];
  ignored: string[];
}

const shown = (value: unknown) => JSON.stringify(value);

/// A field that fits the setting's schema, and how to read it.
function field(setting: Setting, id: string): { input: HTMLElement; read: () => unknown } {
  const { schema, value } = setting;
  const type = Array.isArray(schema.type) ? schema.type.find((one) => one !== "null") : schema.type;
  if (schema.enum) {
    const select = h(
      "select",
      { id },
      schema.enum.map((one) => h("option", { value: JSON.stringify(one), selected: shown(one) === shown(value) }, String(one))),
    );
    return { input: select, read: () => JSON.parse(select.value) };
  }
  if (type === "boolean") {
    const box = h("input", { id, type: "checkbox", checked: value === true });
    return { input: box, read: () => box.checked };
  }
  if (type === "number" || type === "integer") {
    const number = h("input", { id, type: "number", value: String(value ?? ""), step: type === "integer" ? 1 : "any" });
    return { input: number, read: () => (number.value === "" ? null : Number(number.value)) };
  }
  if (type === "string") {
    const text = h("input", { id, value: typeof value === "string" ? value : "", size: 40 });
    return { input: text, read: () => text.value };
  }
  const json = h("textarea", { id, rows: 4, cols: 50, spellcheck: "false" }, JSON.stringify(value, null, 2));
  return { input: json, read: () => JSON.parse(json.value) };
}

export async function settings(): Promise<Node[]> {
  let found = await get<Described>("/api/settings");
  const status = said();
  const canChange = may("admin");
  const settingsPlace = h("div", {});
  const featuresPlace = h("div", {});
  const act = async (path: string, body: Record<string, unknown>, what: string) => {
    try {
      const done = await change<{ done: string }>(path, body, what);
      if (!done) return;
      tell(status, done.done);
      found = await get<Described>("/api/settings");
      show();
    } catch (error) {
      tell(status, problem(error), true);
    }
  };

  const show = () => {
    fill(
      settingsPlace,
      found.settings.length
        ? table(
            "Settings",
            ["Setting", "Value", "Default"],
            found.settings.map((setting, index) => {
              const id = `setting-${index}`;
              const { input, read } = field(setting, id);
              const save = h("button", { type: "button", "aria-label": `Save ${setting.name}` }, "Save");
              save.addEventListener("click", () => {
                let value: unknown;
                try {
                  value = read();
                } catch {
                  tell(status, `${setting.name}: this is not valid JSON`, true);
                  return;
                }
                act("/api/settings/set", { name: setting.name, value }, `Set ${setting.name} to ${shown(value)}`);
              });
              const reset = h("button", { type: "button", "aria-label": `Reset ${setting.name}` }, "Reset");
              reset.addEventListener("click", () =>
                act("/api/settings/reset", { name: setting.name }, `Give ${setting.name} its default, ${shown(setting.default)}`),
              );
              return h(
                "tr",
                {},
                h(
                  "th",
                  { scope: "row" },
                  h("label", { for: id }, setting.name),
                  setting.description ? h("small", { class: "block" }, setting.description) : null,
                ),
                h(
                  "td",
                  {},
                  canChange ? [input, " ", save, setting.isDefault ? null : [" ", reset]] : h("code", {}, shown(setting.value)),
                ),
                h("td", {}, h("code", {}, shown(setting.default))),
              );
            }),
          )
        : h("p", {}, "The app has no settings."),
    );
    const choices = ["on", "off", ...found.roles, ...(found.roles.length ? ["10%", "25%", "50%"] : [])];
    fill(
      featuresPlace,
      found.features.length
        ? table(
            "Features",
            ["Feature", "State"],
            found.features.map((feature, index) => {
              const id = `feature-${index}`;
              const input = h("input", { id, value: feature.typed, list: "feature-choices", size: 12 });
              const save = h("button", { type: "button", "aria-label": `Save ${feature.name}` }, "Save");
              save.addEventListener("click", () =>
                act("/api/settings/set", { name: feature.name, value: input.value.trim() }, `Turn ${feature.name} ${input.value.trim()}`),
              );
              return h(
                "tr",
                {},
                h(
                  "th",
                  { scope: "row" },
                  h("label", { for: id }, feature.name),
                  h("small", { class: "block" }, feature.description),
                ),
                h("td", {}, canChange ? [input, " ", save, h("small", { class: "block" }, feature.state)] : feature.state),
              );
            }),
          )
        : h("p", {}, "The app has no features."),
      h(
        "datalist",
        { id: "feature-choices" },
        choices.map((choice) => h("option", { value: choice })),
      ),
    );
  };
  show();

  const indicators = await kpis();
  return nodes(
    status,
    found.ignored.map((text) => h("p", { class: "bad" }, text)),
    h("h2", {}, "Settings"),
    settingsPlace,
    h("h2", {}, "Features"),
    found.roles.length
      ? h("p", { class: "hint" }, `A feature is on, off, on for a role (${found.roles.join(", ")}), or on for a share of users, such as 20%.`)
      : null,
    featuresPlace,
    indicators,
    h("h2", {}, "Carry to another environment"),
    await exportPart(),
    canChange ? importPart(status, async () => {
      found = await get<Described>("/api/settings");
      show();
    }) : null,
  );
}

async function exportPart(): Promise<Node> {
  const place = h("div", {});
  const button = h("button", { type: "button" }, "Export");
  button.addEventListener("click", async () => {
    const found = await get<{ values: Record<string, unknown> }>("/api/settings/export");
    const text = JSON.stringify(found, null, 2);
    const file = URL.createObjectURL(new Blob([text], { type: "application/json" }));
    fill(
      place,
      h("p", {}, h("a", { href: file, download: "settings.json" }, "Download settings.json")),
      copyable("Or copy", JSON.stringify(found)),
    );
  });
  return h("div", {}, h("p", {}, "What is stored here, which the other dashboard can import after showing what changes. ", button), place);
}

function importPart(status: HTMLElement, changed: () => Promise<void>): Node {
  const text = h("textarea", { id: "import", rows: 5, cols: 60, spellcheck: "false" });
  const review = h("div", {});
  const read = (): Record<string, unknown> | null => {
    try {
      const json = JSON.parse(text.value);
      return json && typeof json === "object" && "values" in json ? json.values : json;
    } catch {
      tell(status, "This is not valid JSON. Paste what Export gives", true);
      return null;
    }
  };
  const form = h(
    "form",
    { class: "stack", "aria-label": "Import settings" },
    h("label", { for: "import" }, "Import: paste what another dashboard exported"),
    text,
    h("button", {}, "Show what changes"),
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const values = read();
    if (!values) return;
    try {
      // Comparing changes nothing, so it needs no confirmation.
      const found = await post<{ changes: { name: string; before: unknown; after: unknown }[]; problems: { name: string; problem: string }[] }>(
        "/api/settings/import",
        { values, apply: false },
      );
      const apply = h("button", { type: "button", class: "primary" }, `Apply ${found.changes.length} changes`);
      apply.disabled = !found.changes.length || found.problems.length > 0;
      apply.addEventListener("click", async () => {
        try {
          const done = await change("/api/settings/import", { values, apply: true }, `Change ${found.changes.map((one) => one.name).join(", ")}`);
          if (!done) return;
          tell(status, `Imported ${found.changes.length} values`);
          fill(review);
          text.value = "";
          await changed();
        } catch (error) {
          tell(status, problem(error), true);
        }
      });
      fill(
        review,
        found.problems.map((one) => h("p", { class: "bad" }, `${one.name}: ${one.problem}`)),
        found.changes.length
          ? table(
              "What changes",
              ["Name", "Now", "Afterwards"],
              found.changes.map((one) =>
                h("tr", {}, h("th", { scope: "row" }, one.name), h("td", {}, one.before === null || one.before === undefined ? "(default)" : h("code", {}, shown(one.before))), h("td", {}, h("code", {}, shown(one.after)))),
              ),
            )
          : h("p", {}, "Nothing would change."),
        h("p", {}, apply),
      );
    } catch (error) {
      tell(status, problem(error), true);
    }
  });
  return h("div", {}, form, review);
}
