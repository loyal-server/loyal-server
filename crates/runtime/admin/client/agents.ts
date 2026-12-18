// The agents that users connect, and what operators turn off for them.
import { get } from "./api.ts";
import { change, copyable, may, said, signsIn, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table, time } from "./format.ts";
import { problem } from "./passkeys.ts";

interface Switched {
  name: string;
  on: boolean;
  /// False for what this version of the app no longer has.
  known: boolean;
  scope?: string;
  readOnly?: boolean;
}

interface Grant {
  id: string;
  email: string;
  role: string;
  name: string;
  from: string;
  scopes: string[];
  created: string;
  ends: string;
  used: string | null;
  calls: number;
  failed: number;
}

interface AdminToken {
  id: string;
  name: string;
  admin: string;
  createdMs: number;
  endsMs: number;
  usedMs: number | null;
}

const day = (ms: number) => time(new Date(ms).toISOString()).slice(0, 10);

/// Tokens of the admin MCP, for owners.
async function adminMcp(): Promise<Node[]> {
  const address = `${location.origin}/mcp`;
  const about = h(
    "p",
    { class: "hint" },
    "Your own agent can read this dashboard: the overview, logs, metrics, audit trail, endpoints, tables and columns, settings and users. It cannot change anything, and it never sees rows of the app's data. Each token reads as a viewer.",
  );
  if (!signsIn()) return [about, h("p", {}, "Tokens are made on the dashboard of a running server, not in development.")];
  const status = said();
  const result = h("div", {});
  const list = h("div", { class: "wide" });
  const reload = async () => {
    const found = await get<{ tokens: AdminToken[] }>("/api/tokens");
    fill(list, rows(found.tokens));
  };
  const act = async (path: string, body: Record<string, unknown>, what: string) => {
    try {
      const done = await change<{ done?: string; token?: string }>(path, body, what);
      if (!done) return;
      fill(result);
      if (done.token) {
        tell(status, "Copy the token now. It is not shown again; whoever has it can read this dashboard.");
        fill(
          result,
          copyable("Token", done.token),
          h("p", { class: "hint" }, "Agents send it as a header: Authorization: Bearer TOKEN. For Claude Code, for example:"),
          copyable("Command", `claude mcp add --transport http ${location.hostname}-admin ${address} --header "Authorization: Bearer ${done.token}"`),
        );
      } else {
        tell(status, done.done ?? "Done");
      }
    } catch (error) {
      tell(status, problem(error), true);
    }
    await reload();
  };
  const rows = (all: AdminToken[]): Node => {
    if (!all.length) return h("p", {}, "There are no tokens.");
    return table(
      "Tokens of the admin MCP",
      ["Name", "Made by", "Made", "Ends", "Last used", "Change"],
      all.map((token) => {
        const end = h("button", { type: "button", "aria-label": `End the token ${token.name}` }, "End");
        end.addEventListener("click", () => act("/api/tokens/end", { id: token.id }, `End the token ${token.name}`));
        return h(
          "tr",
          {},
          h("th", { scope: "row" }, token.name),
          h("td", {}, token.admin),
          h("td", {}, day(token.createdMs)),
          h("td", {}, day(token.endsMs)),
          h("td", {}, token.usedMs ? time(new Date(token.usedMs).toISOString()) : "never"),
          h("td", { class: "actions" }, end),
        );
      }),
    );
  };
  await reload();

  const name = h("input", { id: "token-name", name: "name", required: true, maxlength: 60, autocomplete: "off" });
  const days = h(
    "select",
    { id: "token-days", name: "days" },
    [7, 30, 90, 365].map((count) => h("option", { value: count, selected: count === 90 }, `${count} days`)),
  );
  const form = h(
    "form",
    { class: "filters", "aria-label": "Make a token" },
    h("p", {}, h("label", { for: "token-name" }, "Name"), name),
    h("p", {}, h("label", { for: "token-days" }, "Ends after"), days),
    h("p", {}, h("button", {}, "Make a token")),
  );
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    act("/api/tokens/make", { name: name.value.trim(), days: Number(days.value) }, `Make the token ${name.value.trim()}`);
  });
  return [about, h("p", {}, "Address: ", h("code", {}, address)), form, status, result, list];
}

interface Agents {
  app: boolean;
  roles: Switched[];
  tools: Switched[];
  grants: Grant[];
}

export async function agents(): Promise<Node[]> {
  const status = said();
  const switches = h("div", { class: "call" });
  const list = h("div", { class: "wide" });
  const reload = async () => {
    const found = await get<Agents>("/api/agents");
    fill(switches, shown(found));
    fill(list, rows(found.grants));
  };
  const act = async (path: string, body: Record<string, unknown>, what: string) => {
    try {
      const done = await change<{ done?: string }>(path, body, what);
      if (done) tell(status, done.done ?? "Done");
    } catch (error) {
      tell(status, problem(error), true);
    }
    // Also after a refusal, so that the boxes show what is stored.
    await reload();
  };

  const box = (id: string, label: string, on: boolean, kind: string, name: string, what: string): Node => {
    const input = h("input", { id, type: "checkbox", checked: on, disabled: !may("admin") });
    input.addEventListener("change", () =>
      act("/api/agents/switch", { kind, name, on: input.checked }, `${input.checked ? "Turn on" : "Turn off"} ${what}`),
    );
    return h("p", { class: "check" }, input, h("label", { for: id }, label));
  };

  const shown = (found: Agents): Node[] => {
    const group = (legend: string, items: Node[]) => h("fieldset", {}, h("legend", {}, legend), items);
    const unknown = (one: Switched) => (one.known ? "" : " (not in this version)");
    return [
      box("agents-app", "Agents can call this app", found.app, "app", "", "agent access to the app"),
      found.roles.length
        ? group(
            "Users with the role",
            found.roles.map((role, index) =>
              box(`agents-role-${index}`, `${role.name}${unknown(role)}`, role.on, "role", role.name, `agent access for the role ${role.name}`),
            ),
          )
        : null,
      found.tools.length
        ? group(
            "Tools",
            found.tools.map((tool, index) => {
              const about = tool.known ? ` (${tool.readOnly ? "reads" : "changes"}, ${tool.scope})` : unknown(tool);
              return box(`agents-tool-${index}`, `${tool.name}${about}`, tool.on, "tool", tool.name, `the tool ${tool.name}`);
            }),
          )
        : h("p", {}, "No endpoint is exposed to agents."),
    ].filter((node): node is Node => node !== null);
  };

  const rows = (all: Grant[]): Node => {
    if (!all.length) return h("p", {}, "No user has connected an agent.");
    return table(
      "Connected agents",
      ["User", "Agent", "Permissions", "Connected", "Ends", "Last used", "Calls this week", ...(may("admin") ? ["Change"] : [])],
      all.map((grant) => {
        const disconnect = h("button", { type: "button", "aria-label": `Disconnect ${grant.name} of ${grant.email}` }, "Disconnect");
        disconnect.addEventListener("click", () =>
          act("/api/agents/disconnect", { grant: grant.id }, `Disconnect ${grant.name} from ${grant.from} of ${grant.email}`),
        );
        const failed = grant.failed ? `, ${grant.failed} not done` : "";
        return h(
          "tr",
          {},
          h("th", { scope: "row" }, grant.email, h("br", {}), h("span", { class: "hint" }, grant.role)),
          h("td", {}, grant.name, h("br", {}), h("span", { class: "hint" }, `from ${grant.from}`)),
          h("td", {}, grant.scopes.join(" ")),
          h("td", {}, grant.created),
          h("td", {}, grant.ends),
          h("td", {}, grant.used ?? "never"),
          h("td", { class: "number" }, `${grant.calls}${failed}`),
          may("admin") ? h("td", { class: "actions" }, disconnect) : null,
        );
      }),
      [6],
    );
  };

  await reload();
  return nodes(
    h(
      "p",
      { class: "hint" },
      "Users connect agents from their account. What is turned off here stays off after a restore, and agents are told that more access would not help.",
    ),
    status,
    h("h2", {}, "What agents can do"),
    switches,
    h("h2", {}, "Connected agents"),
    list,
    may("owner") && [h("h2", {}, "Your agent: the admin MCP"), await adminMcp()],
  );
}
