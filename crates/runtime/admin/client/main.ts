// The admin dashboard of one server instance. It shows the environment's name on
// every screen, so that staging is hard to mistake for production.
import { type Admin, ApiError, get, post, type State } from "./api.ts";
import { admins } from "./admins.ts";
import { agents } from "./agents.ts";
import { alerts, count } from "./alerts.ts";
import { appearance } from "./appearance.ts";
import { audit } from "./audit.ts";
import { cards } from "./cards.ts";
import { may, setState } from "./change.ts";
import { data } from "./data.ts";
import { type Child, fill, h } from "./dom.ts";
import { endpoints } from "./endpoints.ts";
import { logs } from "./logs.ts";
import { metrics } from "./metrics.ts";
import { overview } from "./overview.ts";
import { hasPasskeys, join, problem, signIn } from "./passkeys.ts";
import { forget } from "./history.ts";
import { link } from "./router.ts";
import { settings } from "./settings.ts";
import { theme } from "./theme.ts";
import { users } from "./users.ts";

const app = document.querySelector("#app")!;
let state: State;

/// Screens by path. Later steps add more.
const screens: { path: string; title: string; show: () => Promise<Node[]>; owners?: boolean }[] = [
  { path: "/", title: "Overview", show: () => overview(state) },
  { path: "/endpoints", title: "Endpoints", show: endpoints },
  { path: "/data", title: "Data", show: data },
  { path: "/users", title: "Users", show: users },
  { path: "/agents", title: "Agents", show: agents },
  { path: "/logs", title: "Logs", show: logs },
  { path: "/metrics", title: "Metrics", show: metrics },
  { path: "/alerts", title: "Alerts", show: alerts },
  { path: "/theme", title: "Theme", show: theme },
  { path: "/audit", title: "Audit trail", show: audit },
  { path: "/admins", title: "Admins", show: admins, owners: true },
  { path: "/settings", title: "Settings", show: settings },
];

/// The screens that this admin may open.
const open = () => screens.filter((screen) => !screen.owners || may("owner"));

async function start(): Promise<void> {
  try {
    state = await get<State>("/api/state");
    setState(state);
  } catch (error) {
    fill(app, h("main", { id: "main", tabindex: -1 }, h("h1", {}, "Admin"), h("p", { role: "alert" }, problem(error))));
    return;
  }
  render();
}

function environment(): Node {
  const name = state.environment ?? "no ENVIRONMENT_NAME";
  const note = state.environment ? null : h("span", {}, ", treated as production");
  return h(
    "p",
    { class: state.production ? "environment production" : "environment", "aria-label": "Environment" },
    h("strong", {}, name),
    note,
  );
}

function header(admin: Admin | null): Node {
  return h(
    "header",
    {},
    h(
      "p",
      { class: "app" },
      // The name of the app follows, so it says nothing more.
      state.logo && h("img", { class: "logo", src: "/_app/logo", alt: "" }),
      h("strong", {}, state.app),
      ` ${state.version}`,
    ),
    environment(),
    appearance(),
    admin &&
      h(
        "p",
        { class: "who" },
        `${admin.name} (${admin.role}) `,
        state.gate.signIn && h("button", { type: "button", onclick: signOut }, "Sign out"),
      ),
  );
}

function nav(current: string): Node {
  return h(
    "nav",
    { "aria-label": "Screens" },
    h(
      "ul",
      {},
      open().map((screen) =>
        h(
          "li",
          {},
          (() => {
            const anchor = link(screen.path, screen.title);
            if (screen.path === current) anchor.setAttribute("aria-current", "page");
            return anchor;
          })(),
        ),
      ),
    ),
  );
}

/// Each new screen replaces the one before, unless that one is still loading.
let shown = 0;

async function render(): Promise<void> {
  const main = h("main", { id: "main", tabindex: -1 });
  if (!state.admin) {
    document.title = `Sign in · ${state.app} admin`;
    fill(app, header(null), main);
    fill(main, ...signInScreen());
    return;
  }
  const screen = open().find((screen) => screen.path === location.pathname) ?? null;
  document.title = `${screen?.title ?? "Not found"} · ${state.app} ${state.environment ?? ""} admin`;
  fill(app, header(state.admin), nav(location.pathname), main);
  count(state.alerts);
  if (!screen) {
    fill(main, h("h1", {}, "There is no such screen"), h("p", {}, link("/", "Overview")));
    return;
  }
  const number = ++shown;
  const status = h("p", { role: "status" }, "Loading…");
  fill(main, h("h1", {}, screen.title), status);
  try {
    const content = await screen.show();
    if (number !== shown) return;
    status.remove();
    main.append(...cards(content));
  } catch (error) {
    if (number !== shown) return;
    if (error instanceof ApiError && error.status === 401) {
      state.admin = null;
      render();
      return;
    }
    status.setAttribute("role", "alert");
    status.className = "problem";
    status.textContent = problem(error);
  }
}

/// After moving to another screen, its heading comes next for the keyboard.
async function moved(): Promise<void> {
  // A person asked for another screen, so this counts as use anyway.
  const found = await get<State>("/api/state").catch(() => null);
  if (found) state.alerts = found.alerts;
  await render();
  document.querySelector<HTMLElement>("#main")?.focus();
}

async function signOut(): Promise<void> {
  await post("/api/sign-out").catch(() => null);
  // The next person at this browser should not read them.
  forget();
  state.admin = null;
  history.replaceState(null, "", "/");
  render();
}

function alertPlace(): HTMLElement {
  return h("p", { class: "problem", role: "alert" });
}

function signInScreen(): Node[] {
  if (!hasPasskeys()) {
    return [
      h("h1", {}, "Sign in"),
      h("p", { role: "alert" }, "This browser has no passkeys, which admins need. Use another, or open the dashboard at localhost."),
    ];
  }
  const first = state.gate.firstAdmin === true;
  const codePart = codeForm(first);
  if (first) {
    return [
      h("h1", {}, "Create the first admin"),
      h("p", {}, "The server printed a code when it started. It works once, for an hour. The operator can make a new one with: admin invite NAME"),
      codePart,
    ];
  }
  const said = alertPlace();
  const button = h("button", { type: "button", class: "primary" }, "Sign in with a passkey");
  button.addEventListener("click", async () => {
    button.disabled = true;
    said.textContent = "";
    try {
      state.admin = await signIn();
      render();
    } catch (error) {
      said.textContent = problem(error);
    } finally {
      button.disabled = false;
    }
  });
  return [
    h("h1", {}, "Sign in"),
    h("p", {}, button),
    said,
    h("h2", {}, "With a code"),
    h("p", {}, "New admins, and those who lost their passkeys, get a code from the operator: admin invite NAME"),
    codePart,
  ];
}

/// Asks for the code, then for a name if the admin chooses one, then makes the
/// passkey.
function codeForm(first: boolean): Node {
  const said = alertPlace();
  const code = h("input", { id: "code", name: "code", autocomplete: "off", spellcheck: "false", required: true, "aria-describedby": "code-hint" });
  const form = h(
    "form",
    { class: "stack" },
    h("label", { for: "code" }, "Code"),
    code,
    h("small", { id: "code-hint" }, "Such as 7KQ2-M9XD"),
    h("button", { class: first ? "primary" : "" }, "Continue"),
    said,
  );
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    said.textContent = "";
    try {
      const invite = await post<{ name: string | null; role: string; exists: boolean }>("/api/sign-in/code", {
        code: code.value,
      });
      fill(form, ...passkeyStep(code.value, invite));
      form.querySelector<HTMLElement>("input, button")?.focus();
    } catch (error) {
      said.textContent = problem(error);
      code.focus();
    }
  });
  return form;
}

function passkeyStep(code: string, invite: { name: string | null; role: string; exists: boolean }): Child[] {
  const said = alertPlace();
  const name = h("input", { id: "name", name: "name", autocomplete: "username", required: true, maxlength: 60 });
  const button = h("button", { type: "button", class: "primary" }, "Create a passkey");
  button.addEventListener("click", async () => {
    if (!invite.name && !name.reportValidity()) return;
    button.disabled = true;
    said.textContent = "";
    try {
      state.admin = await join(code, invite.name ?? name.value.trim());
      state.gate.firstAdmin = false;
      render();
    } catch (error) {
      said.textContent = error instanceof ApiError && error.code === "wrong_code" ? error.message : problem(error);
    } finally {
      button.disabled = false;
    }
  });
  const about = invite.exists
    ? `This adds a passkey for ${invite.name}.`
    : invite.name
      ? `This makes the admin ${invite.name}, with the role ${invite.role}.`
      : `Choose your name. You will be an ${invite.role}, who can do everything.`;
  return [
    h("p", {}, about, " Your device keeps the passkey, and asks for your fingerprint, face or PIN to use it."),
    !invite.name && [h("label", { for: "name" }, "Your name"), name],
    button,
    said,
  ];
}

addEventListener("popstate", render);
addEventListener("navigate", moved);
start();
