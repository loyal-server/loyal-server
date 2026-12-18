// The app's users, as `my-app users` shows and changes them.
import { get } from "./api.ts";
import { change, copyable, may, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table } from "./format.ts";
import { problem } from "./passkeys.ts";

interface User {
  email: string;
  role: string;
  state: string;
  invitedUntil: string | null;
  knownRole: boolean;
}

interface Users {
  roles: string[];
  users: User[];
}

function roleSelect(id: string, roles: string[], chosen: string, label?: string): HTMLSelectElement {
  return h(
    "select",
    { id, name: "role", "aria-label": label ?? null },
    roles.map((role) => h("option", { value: role, selected: role === chosen }, role)),
    roles.includes(chosen) ? null : h("option", { value: chosen, selected: true, disabled: true }, `${chosen} (unknown)`),
  );
}

export async function users(): Promise<Node[]> {
  const found = await get<Users>("/api/users");
  if (!found.roles.length) return [h("p", {}, "The app has no users, because app.config.ts declares no roles.")];
  const status = said();
  const result = h("div", {});
  const reload = async () => {
    const again = await get<Users>("/api/users");
    fill(list, rows(again));
  };
  const act = async (path: string, body: Record<string, unknown>, what: string) => {
    try {
      const done = await change<{ done?: string; link?: string }>(path, body, what);
      if (!done) return;
      fill(result);
      if (done.link) {
        tell(status, `${what}: done. Send this link to them; whoever has it can use the account.`);
        fill(result, copyable("Link", done.link));
      } else {
        tell(status, done.done ?? "Done");
      }
      await reload();
    } catch (error) {
      tell(status, problem(error), true);
    }
  };

  const rows = (users: Users): Node => {
    if (!users.users.length) return h("p", {}, "There are no users yet.");
    const filter = search.value.trim().toLowerCase();
    const shown = users.users.filter((user) => user.email.toLowerCase().includes(filter));
    return table(
      "Users",
      ["Email", "Role", "State", ...(may("admin") ? ["Change"] : [])],
      shown.map((user, index) => {
        const role = roleSelect(`role-${index}`, users.roles, user.role, `Role of ${user.email}`);
        role.disabled = !may("admin");
        role.addEventListener("change", () =>
          act("/api/users/role", { email: user.email, role: role.value }, `Give ${user.email} the role ${role.value}`),
        );
        const button = (text: string, path: string, what: string, body: Record<string, unknown> = {}) => {
          const one = h("button", { type: "button", "aria-label": `${text}: ${user.email}` }, text);
          one.addEventListener("click", () => act(path, { email: user.email, ...body }, what));
          return one;
        };
        const state = user.state === "invited" && user.invitedUntil ? `invited until ${user.invitedUntil}` : user.state;
        return h(
          "tr",
          {},
          h("th", { scope: "row" }, user.email),
          h("td", {}, role),
          h("td", {}, state),
          may("admin") &&
            h(
              "td",
              { class: "actions" },
              user.state !== "invited" && user.state !== "disabled"
                ? button("Link", "/api/users/link", `Make a link for ${user.email} to choose a new password`)
                : null,
              user.state === "signed in"
                ? button("Sign out", "/api/users/sign-out", `End all sessions and API tokens of ${user.email}`, { tokens: true })
                : null,
              user.state === "disabled"
                ? button("Enable", "/api/users/enable", `Let ${user.email} sign in again`)
                : user.state !== "invited"
                  ? button("Disable", "/api/users/disable", `Disable ${user.email}, and end their sessions, tokens and agents`)
                  : null,
              button(
                "Delete",
                "/api/users/delete",
                `Delete ${user.email}. What the app has stored about them stays`,
              ),
            ),
        );
      }),
    );
  };

  const search = h("input", { id: "search", type: "search", name: "search" });
  const list = h("div", { class: "wide" });
  search.addEventListener("input", () => fill(list, rows(found)));
  fill(list, rows(found));

  const invite = (() => {
    if (!may("admin")) return null;
    const email = h("input", { id: "email", type: "email", name: "email", required: true, autocomplete: "off" });
    const role = roleSelect("invite-role", found.roles, found.roles[0]);
    const form = h(
      "form",
      { class: "filters", "aria-label": "Invite somebody" },
      h("p", {}, h("label", { for: "email" }, "Email"), email),
      h("p", {}, h("label", { for: "invite-role" }, "Role"), role),
      h("p", {}, h("button", {}, "Invite")),
    );
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      act("/api/users/invite", { email: email.value.trim(), role: role.value }, `Invite ${email.value.trim()} as ${role.value}`);
    });
    return form;
  })();

  return nodes(
    invite && [h("h2", {}, "Invite somebody"), invite],
    status,
    result,
    h("h2", {}, "All users"),
    h("p", { class: "filters" }, h("label", { for: "search" }, "Find"), search),
    list,
  );
}
