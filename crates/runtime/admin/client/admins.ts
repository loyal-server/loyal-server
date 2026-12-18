// Admins of this dashboard, for owners. As `my-app admin` shows and changes them.
import { get } from "./api.ts";
import { change, copyable, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table, time } from "./format.ts";
import { problem } from "./passkeys.ts";

interface Listed {
  name: string;
  role: string;
  createdMs: number;
  signedInMs: number | null;
  passkeys: number;
  isYou: boolean;
}

const ROLES = ["viewer", "admin", "owner"];

function roleSelect(id: string, chosen: string, label?: string): HTMLSelectElement {
  return h(
    "select",
    { id, "aria-label": label ?? null },
    ROLES.map((role) => h("option", { value: role, selected: role === chosen }, role)),
  );
}

export async function admins(): Promise<Node[]> {
  const status = said();
  const result = h("div", {});
  const list = h("div", { class: "wide" });
  const reload = async () => {
    const found = await get<{ admins: Listed[] }>("/api/admins");
    fill(list, rows(found.admins));
  };
  const act = async (path: string, body: Record<string, unknown>, what: string) => {
    try {
      const done = await change<{ done?: string; code?: string; exists?: boolean }>(path, body, what);
      if (!done) return;
      fill(result);
      if (done.code) {
        tell(status, `Give this code to ${body.name}. It works once, for an hour, on this dashboard's sign-in page.`);
        fill(result, copyable("Code", done.code));
      } else {
        tell(status, done.done ?? "Done");
      }
      await reload();
    } catch (error) {
      tell(status, problem(error), true);
    }
  };
  const rows = (all: Listed[]): Node =>
    table(
      "Admins",
      ["Name", "Role", "Passkeys", "Last signed in", "Change"],
      all.map((admin, index) => {
        const role = roleSelect(`admin-role-${index}`, admin.role, `Role of ${admin.name}`);
        role.addEventListener("change", () =>
          act("/api/admins/role", { name: admin.name, role: role.value }, `Give ${admin.name} the role ${role.value}`),
        );
        const button = (text: string, path: string, what: string) => {
          const one = h("button", { type: "button", "aria-label": `${text}: ${admin.name}` }, text);
          one.addEventListener("click", () => act(path, { name: admin.name }, what));
          return one;
        };
        return h(
          "tr",
          {},
          h("th", { scope: "row" }, admin.name, admin.isYou ? " (you)" : ""),
          h("td", {}, role),
          h("td", { class: "number" }, String(admin.passkeys)),
          h("td", {}, admin.signedInMs ? time(new Date(admin.signedInMs).toISOString()) : "never"),
          h(
            "td",
            { class: "actions" },
            button("New passkey", "/api/admins/invite", `Make a code for ${admin.name} to add a passkey`),
            button("Sign out", "/api/admins/sign-out", `End all sessions of ${admin.name}`),
            button("Remove", "/api/admins/remove", `Remove ${admin.name}, with their passkeys`),
          ),
        );
      }),
    );
  await reload();

  const name = h("input", { id: "admin-name", name: "name", required: true, maxlength: 60, autocomplete: "off" });
  const role = roleSelect("admin-new-role", "viewer");
  const form = h(
    "form",
    { class: "filters", "aria-label": "Invite an admin" },
    h("p", {}, h("label", { for: "admin-name" }, "Name"), name),
    h("p", {}, h("label", { for: "admin-new-role" }, "Role"), role),
    h("p", {}, h("button", {}, "Make a code")),
  );
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    act("/api/admins/invite", { name: name.value.trim(), role: role.value }, `Make ${name.value.trim()} an admin with the role ${role.value}`);
  });
  return nodes(
    h("p", { class: "hint" }, "Viewers see everything. Admins also change users and settings. Owners also manage admins."),
    h("h2", {}, "Invite an admin"),
    form,
    status,
    result,
    h("h2", {}, "All admins"),
    list,
  );
}
