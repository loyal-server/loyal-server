// The agents that users connect, and what operators turn off for them.
import { get } from "./api.ts";
import { change, may, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table } from "./format.ts";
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
  );
}
