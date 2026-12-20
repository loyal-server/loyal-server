// Every endpoint, what it takes and returns, and calls as a user or a visitor.
// The calls really run, as if that user had made them.
import { ApiError, get, post } from "./api.ts";
import { change, may, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { milliseconds, table } from "./format.ts";
import { problem } from "./passkeys.ts";
import { link, navigate, withQuery } from "./router.ts";
import { chosenTime, type Step, timeSelect, trafficCharts } from "./traffic.ts";
import { type Field, field, fits, type Schema } from "./schema-form.ts";

interface Endpoint {
  name: string;
  description?: string;
  method: string;
  path: string;
  access: "public" | "user" | string[];
  scope?: string;
  input?: Schema;
  output?: Schema;
  errors: Record<string, { status: number; message: string }>;
  mcp?: { readOnly: boolean };
  limits: { seconds: number; memoryMB: number; bodyKB: number; atOnce?: number; perMinute: number };
  db?: { read?: string[]; write?: string[] };
  changes: boolean;
}

interface Called {
  status: number;
  body: unknown;
  tookMs: number;
  requestId: string;
}

function access(endpoint: Endpoint): string {
  if (endpoint.access === "public") return "Everyone";
  if (endpoint.access === "user") return "Signed-in users";
  return `Roles: ${endpoint.access.join(", ")}`;
}

export async function endpoints(): Promise<Node[]> {
  const found = await get<{ endpoints: Endpoint[]; roles: string[] }>("/api/endpoints");
  const name = new URLSearchParams(location.search).get("name");
  if (name !== null) {
    const endpoint = found.endpoints.find((one) => one.name === name);
    if (!endpoint) return [h("p", { role: "alert", class: "problem" }, `There is no endpoint ${name}. `), link("/endpoints", "All endpoints")];
    return one(endpoint, await traffic(endpoint.name));
  }
  if (!found.endpoints.length) return [h("p", {}, "The app has no endpoints.")];
  const rows = found.endpoints.map((endpoint) =>
    h(
      "tr",
      {},
      h("th", { scope: "row" }, link(withQuery("/endpoints", { name: endpoint.name }), endpoint.name)),
      h("td", {}, h("code", {}, `${endpoint.method} ${endpoint.path}`)),
      h("td", {}, access(endpoint)),
      h("td", {}, endpoint.description ?? ""),
    ),
  );
  return [h("div", { class: "wide" }, table("Endpoints", ["Name", "Address", "Who may call", "Description"], rows))];
}

function facts(endpoint: Endpoint): Node {
  const limits = endpoint.limits;
  const pairs: [string, string][] = [
    ["Address", `${endpoint.method} ${endpoint.path}`],
    ["Who may call", access(endpoint)],
    ["Tokens and agents", endpoint.scope ? `with the scope ${endpoint.scope}` : "cannot call it"],
    ["Agents see it", endpoint.mcp ? (endpoint.mcp.readOnly ? "yes, as read-only" : "yes") : "no"],
    ["Tables it reads", endpoint.db?.read?.join(", ") || "none"],
    ["Tables it writes", endpoint.db?.write?.join(", ") || "none"],
    [
      "Limits",
      `${limits.seconds} s, ${limits.memoryMB} MB, ${limits.bodyKB} kB of input, ${limits.perMinute} calls a minute from each client` +
        (limits.atOnce ? `, ${limits.atOnce} at once` : ""),
    ],
  ];
  return h("dl", { class: "facts" }, pairs.map(([term, text]) => [h("dt", {}, term), h("dd", {}, text)]));
}

function schemaBlock(title: string, schema: Schema | undefined, none: string): Node {
  if (!schema) return h("p", {}, none);
  return h("details", {}, h("summary", {}, title), h("pre", { class: "box" }, JSON.stringify(schema, null, 2)));
}

/// How the endpoint was called over a time. Nothing without a record of calls.
async function traffic(name: string): Promise<Node[]> {
  const since = chosenTime();
  const found = await get<{ series: Step[] }>(withQuery("/api/series", { endpoint: name, since }));
  if (!found.series.length) return [];
  const charts = trafficCharts(found.series, "Response time");
  const select = timeSelect(since, (chosen) => navigate(withQuery("/endpoints", { name, since: chosen })));
  return nodes(
    h(
      "section",
      { class: "card row" },
      h("h2", {}, "Over time"),
      h("p", { class: "filters" }, h("label", { for: "since" }, "Show the last"), select),
      charts.length ? null : h("p", {}, "No calls in this time."),
      h("p", {}, link(withQuery("/logs", { endpoint: name, since }), "Its requests")),
    ),
    charts,
  );
}

function one(endpoint: Endpoint, overTime: Node[]): Node[] {
  const errors = Object.entries(endpoint.errors);
  return nodes(
    h("p", {}, link("/endpoints", "All endpoints")),
    h("h2", {}, endpoint.name),
    endpoint.description && h("p", {}, endpoint.description),
    facts(endpoint),
    overTime,
    may("admin") ? caller(endpoint) : h("p", {}, "Admins can call it from here. Your role only looks."),
    h("h2", {}, "What it takes and returns"),
    schemaBlock("Input schema", endpoint.input, "It takes no input."),
    schemaBlock("Output schema", endpoint.output, "It returns nothing."),
    errors.length > 0 && h("h3", {}, "Errors it can return"),
    errors.length > 0 &&
      h(
        "div",
        { class: "wide" },
        table(
          "Errors it can return",
          ["Code", "Status", "Message"],
          errors.map(([code, error]) => h("tr", {}, h("th", { scope: "row" }, h("code", {}, code)), h("td", { class: "number" }, error.status), h("td", {}, error.message))),
          [1],
        ),
      ),
  );
}

/// The form, the JSON editor, who calls, and the answer.
function caller(endpoint: Endpoint): Node {
  const result = h("div", { class: "result", "aria-live": "polite" });
  const status = said();
  const place = h("div", {});
  const input = endpoint.input;
  let form: Field | null = null;
  let editor: HTMLTextAreaElement | null = null;

  const showForm = (start?: unknown) => {
    form = field(input!, "Input", true, start);
    editor = null;
    fill(place, form.node);
  };
  const showEditor = (text: string) => {
    form = null;
    editor = h("textarea", { id: "json", rows: 10, spellcheck: "false", class: "code", "aria-describedby": "json-hint" });
    editor.value = text;
    fill(place, h("p", { class: "field" }, h("label", { for: "json" }, "Input as JSON"), editor, h("small", { id: "json-hint", class: "hint" }, "The server checks it against the input schema.")));
  };
  const current = (): unknown => {
    if (form) return form.value();
    const text = editor?.value.trim() ?? "";
    return text === "" ? null : JSON.parse(text);
  };

  const formFits = !!input && fits(input);
  const toggle = h("button", { type: "button" });
  const setToggle = () => {
    toggle.textContent = form ? "Edit as JSON" : "Use the form";
    toggle.hidden = !formFits;
  };
  if (!input) {
    place.append(h("p", {}, "It takes no input."));
    toggle.hidden = true;
  } else if (formFits) {
    showForm();
    setToggle();
  } else {
    showEditor(JSON.stringify(input.default ?? (input.type === "object" ? {} : null), null, 2));
    place.prepend(h("p", {}, "The form cannot show this input, so it is JSON."));
    setToggle();
  }
  toggle.addEventListener("click", () => {
    try {
      if (form) showEditor(JSON.stringify(current() ?? null, null, 2));
      else showForm(current());
      tell(status, "");
      setToggle();
      place.querySelector<HTMLElement>("input, select, textarea")?.focus();
    } catch {
      tell(status, "This is not valid JSON, so the form cannot show it.", true);
    }
  });

  // Who calls.
  const visitor = h("input", { type: "radio", name: "as", id: "as-visitor", value: "", checked: endpoint.access === "public" });
  const user = h("input", { type: "radio", name: "as", id: "as-user", value: "user", checked: endpoint.access !== "public" });
  const email = h("input", { id: "as-email", type: "email", list: "user-emails", autocomplete: "off", "aria-label": "Email of the user" });
  const emails = h("datalist", { id: "user-emails" });
  get<{ users: { email: string; role: string; state: string }[] }>("/api/users")
    .then((found) => fill(emails, found.users.filter((one) => one.state !== "invited").map((one) => h("option", { value: one.email }, one.role))))
    .catch(() => null);
  email.addEventListener("focus", () => (user.checked = true));

  const button = h("button", { class: "primary" }, "Call");
  const send = h(
    "form",
    { class: "call" },
    h("fieldset", {}, h("legend", {}, "Call as"), h("p", { class: "check" }, visitor, h("label", { for: "as-visitor" }, "A visitor, not signed in")), h("p", { class: "check" }, user, h("label", { for: "as-user" }, "The user"), email), emails),
    place,
    h("p", {}, button, " ", toggle),
    status,
  );
  send.addEventListener("submit", async (event) => {
    event.preventDefault();
    let value: unknown;
    try {
      value = current();
    } catch {
      tell(status, "This is not valid JSON.", true);
      editor?.focus();
      return;
    }
    const as = user.checked ? email.value.trim() : null;
    if (user.checked && !as) {
      tell(status, "Give the user's email address, or call as a visitor.", true);
      email.focus();
      return;
    }
    const body = { name: endpoint.name, input: value ?? null, as };
    const who = as ?? "a visitor";
    button.disabled = true;
    tell(status, "Calling…");
    try {
      const called = endpoint.changes
        ? await change<Called>("/api/endpoints/call", body, `Call ${endpoint.name} as ${who}. It can change data`)
        : await post<Called>("/api/endpoints/call", body);
      if (!called) {
        tell(status, "Not called.");
        return;
      }
      tell(status, `Answered with ${called.status}.`, called.status >= 400);
      fill(result, answer(called));
    } catch (error) {
      tell(status, error instanceof ApiError ? error.message : problem(error), true);
    } finally {
      button.disabled = false;
    }
  });
  return h("section", { "aria-labelledby": "call-heading" }, h("h2", { id: "call-heading" }, "Call it"), send, result);
}

function answer(called: Called): Node[] {
  const text = typeof called.body === "string" ? called.body : JSON.stringify(called.body, null, 2);
  return [
    h("h3", {}, "Answer"),
    h(
      "dl",
      { class: "facts" },
      h("dt", {}, "Status"),
      h("dd", { class: called.status >= 400 ? "bad" : null }, String(called.status)),
      h("dt", {}, "Took"),
      h("dd", {}, milliseconds(called.tookMs)),
      h("dt", {}, "Request"),
      h("dd", {}, link(withQuery("/logs", { request: called.requestId }), called.requestId)),
    ),
    h("pre", { class: "box", "aria-label": "Body" }, text),
  ];
}
