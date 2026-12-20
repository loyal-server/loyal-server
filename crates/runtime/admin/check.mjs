// Checks every screen of the admin dashboard, and the app's own pages for agents,
// with axe-core and by keyboard, in headless Chrome, light and dark. Runs on a developer's machine, like the passkey
// checks: Chrome's virtual authenticator signs in.
//
//   node crates/runtime/admin/check.mjs PROGRAM AXE
//
// PROGRAM is an app built from examples/orders, such as
// examples/orders/dist/orders-0.1.0-macos-arm64. AXE is axe.min.js from the
// axe-core package. CHROME names Chrome, if it is not in the usual place.
//
// The app runs with a data folder of its own, which is deleted at the end. Exits
// with 1 if anything is found. With SCREENSHOTS naming a folder, a picture of
// each page goes there too.

import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { createServer } from "node:http";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { createInterface } from "node:readline";

const [program, axePath] = process.argv.slice(2);
if (!program || !axePath) {
  console.error("Use: node check.mjs PROGRAM AXE");
  process.exit(2);
}
const axe = readFileSync(axePath, "utf8");
const chromePath =
  process.env.CHROME ??
  (process.platform === "darwin" ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" : "google-chrome");
const folder = mkdtempSync(join(tmpdir(), "admin-check-"));
const pause = (ms) => new Promise((done) => setTimeout(done, ms));
const children = [];
let failures = 0;

async function stop(code) {
  const ended = children.map((child) => (child.exitCode === null ? new Promise((done) => child.once("exit", done)) : null));
  for (const child of children) child.kill();
  await Promise.all(ended);
  rmSync(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  process.exit(code);
}

// The app, with the dashboard on a port of its own.
const app = spawn(program, ["serve", "--port", "0"], {
  env: {
    ...process.env,
    DATA_DIR: join(folder, "data"),
    ADMIN_ADDRESS: "127.0.0.1:0",
    ENVIRONMENT_NAME: "staging",
    LOG_FORMAT: "text",
  },
  stdio: ["ignore", "pipe", "ignore"],
});
children.push(app);
const started = await new Promise((done, failed) => {
  const found = {};
  setTimeout(() => failed(new Error("the app did not start")), 30_000);
  createInterface({ input: app.stdout }).on("line", (line) => {
    found.base ??= line.match(/^Admin {2}(http:\/\/localhost:\d+)/)?.[1];
    found.code ??= line.match(/enter the code (\S+)/)?.[1];
    if (found.base && found.code) done(found);
  });
}).catch((error) => {
  console.error(error.message);
  return stop(2);
});
const base = started.base;

// Chrome, driven through its debugging protocol.
const profile = join(folder, "chrome");
const chrome = spawn(
  chromePath,
  ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--window-size=1200,900", "about:blank"],
  { stdio: "ignore" },
);
children.push(chrome);
let port;
for (let tries = 0; tries < 100 && !port; tries++) {
  await pause(100);
  try {
    port = readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0];
  } catch {}
}
let targets;
for (let tries = 0; tries < 50 && !targets?.some((one) => one.type === "page"); tries++) {
  await pause(100);
  targets = await fetch(`http://127.0.0.1:${port}/json`).then((answer) => answer.json()).catch(() => null);
}
const socket = new WebSocket(targets.find((one) => one.type === "page").webSocketDebuggerUrl);
await new Promise((done) => (socket.onopen = done));
let next = 0;
const waiting = new Map();
const browserSaid = [];
socket.onmessage = ({ data }) => {
  const message = JSON.parse(data);
  if (message.method === "Page.javascriptDialogOpening") send("Page.handleJavaScriptDialog", { accept: true });
  if (message.method === "Runtime.exceptionThrown") browserSaid.push(message.params.exceptionDetails.exception?.description ?? "an exception");
  if (message.method === "Log.entryAdded" && message.params.entry.level === "error") {
    const { text, url } = message.params.entry;
    // Whether an app has an icon is up to the app.
    if (!url?.endsWith("/favicon.ico")) browserSaid.push(url ? `${text}: ${url}` : text);
  }
  waiting.get(message.id)?.(message);
  waiting.delete(message.id);
};
function send(method, params = {}) {
  return new Promise((done) => {
    waiting.set(++next, done);
    socket.send(JSON.stringify({ id: next, method, params }));
  });
}
async function run(expression) {
  const answer = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (answer.result.exceptionDetails) throw new Error(answer.result.exceptionDetails.exception?.description ?? expression);
  return answer.result.result.value;
}
async function go(path) {
  await goTo(base + path);
}
async function goTo(url) {
  await send("Page.navigate", { url });
  await settle();
}
/// Until the dashboard has drawn the screen.
async function settle() {
  for (let tries = 0; tries < 50; tries++) {
    await pause(100);
    const busy = await run("document.readyState !== 'complete' || !!document.querySelector('[role=status]')?.textContent.endsWith('…')");
    if (!busy) break;
  }
  await pause(200);
}
async function click(label) {
  const found = await run(`(() => {
    const one = [...document.querySelectorAll("button, a")].find((element) =>
      element.textContent.trim() === ${JSON.stringify(label)} || element.getAttribute("aria-label") === ${JSON.stringify(label)});
    if (!one) return false;
    one.click();
    return true;
  })()`);
  if (!found) throw new Error(`there is no button or link "${label}"`);
  await settle();
}
async function key(name, code, number) {
  for (const type of ["keyDown", "keyUp"]) {
    await send("Input.dispatchKeyEvent", { type, key: name, code, windowsVirtualKeyCode: number });
  }
}

/// axe-core's findings, as lines.
async function audit() {
  const loaded = await run("typeof axe !== 'undefined'");
  if (!loaded) await run(axe);
  const found = await run(`axe.run(document, {
      runOnly: { type: "tag", values: ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"] },
    }).then((result) => result.violations.map((one) =>
      \`\${one.impact}: \${one.id}: \${one.help} (\${one.nodes.slice(0, 3).map((node) => node.target.join(" ")).join("; ")}\${one.nodes.length > 3 ? "; …" : ""})\`))`);
  return found;
}

/// Tabs through the page. The skip link comes first, where there is a menu to
/// skip; every control can be reached; and each one shows that it has focus.
async function keyboard(hasMenu) {
  const problems = [];
  // Tab starts where the last click was, unless something else gets focus.
  await run(`(() => {
    window.scrollTo(0, 0);
    document.body.tabIndex = -1;
    document.body.focus();
    document.body.removeAttribute("tabindex");
  })()`);
  const controls = await run(`(() => {
    const all = [...document.querySelectorAll("a[href], button, input, select, textarea, summary, [tabindex]")]
      .filter((one) => !one.disabled && one.getAttribute("tabindex") !== "-1" && one.type !== "hidden" && one.getClientRects().length > 0
        && getComputedStyle(one).visibility !== "hidden"
        // What a closed section holds is not there to be reached.
        && (one.tagName === "SUMMARY" || !one.closest("details:not([open])")));
    all.forEach((one, index) => one.dataset.control = String(index));
    // Only one of a group of radio buttons is a stop.
    const groups = new Set();
    return all.filter((one) => {
      if (one.type !== "radio") return true;
      if (groups.has(one.name)) return false;
      groups.add(one.name);
      return true;
    }).map((one) => one.dataset.control);
  })()`);
  const reached = new Set();
  for (let stop = 0; stop < controls.length + 3; stop++) {
    await key("Tab", "Tab", 9);
    const focused = await run(`(() => {
      const one = document.activeElement;
      if (!one || one === document.body) return null;
      const style = getComputedStyle(one);
      const shows = (style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0) || style.boxShadow !== "none";
      const name = (one.getAttribute("aria-label") || one.textContent || one.id || one.tagName).trim().slice(0, 40);
      const group = one.type === "radio" ? [...document.querySelectorAll(\`input[type=radio][name="\${one.name}"]\`)].map((radio) => radio.dataset.control) : [];
      return { control: one.dataset.control, group, shows, name, isSkip: one.classList.contains("skip") };
    })()`);
    if (!focused) break;
    if (hasMenu && stop === 0 && !focused.isSkip) problems.push(`the first stop is "${focused.name}", not the link past the menu`);
    if (!focused.shows) problems.push(`"${focused.name}" does not show that it has focus`);
    if (reached.has(focused.control)) break;
    reached.add(focused.control);
    for (const radio of focused.group) reached.add(radio);
  }
  const missed = controls.filter((one) => !reached.has(one));
  if (missed.length) {
    const names = await run(`${JSON.stringify(missed)}.map((one) => {
      const element = document.querySelector(\`[data-control="\${one}"]\`);
      return (element.getAttribute("aria-label") || element.textContent || element.id || element.tagName).trim().slice(0, 40);
    })`);
    problems.push(`Tab never reaches: ${names.join(", ")}`);
  }
  return problems;
}

/// The app's own pages have no menu to skip.
async function check(name, hasMenu = true) {
  for (const scheme of ["light", "dark"]) {
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    await pause(100);
    const problems = [...(await audit()), ...(scheme === "light" ? await keyboard(hasMenu) : [])];
    if (process.env.SCREENSHOTS) {
      const { result } = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true });
      mkdirSync(process.env.SCREENSHOTS, { recursive: true });
      writeFileSync(join(process.env.SCREENSHOTS, `${name.replaceAll(/[^a-z0-9]+/g, "-")}-${scheme}.png`), Buffer.from(result.data, "base64"));
    }
    failures += problems.length;
    console.log(`${problems.length ? "FAIL" : "ok  "}  ${name} (${scheme})`);
    for (const problem of problems) console.log(`        ${problem}`);
  }
}

/// What an agent on this computer serves: its document, and the page that the
/// browser comes back to.
async function agentServer() {
  let back;
  const codes = [];
  const server = createServer((request, answer) => {
    const url = new URL(request.url, back);
    if (url.pathname === "/client.json") {
      answer.setHeader("content-type", "application/json");
      answer.end(JSON.stringify({ client_id: `${back}/client.json`, client_name: "Checking agent", redirect_uris: [`${back}/callback`] }));
    } else if (url.pathname === "/callback") {
      codes.push(url.searchParams.get("code"));
      answer.setHeader("content-type", "text/html");
      answer.end("<!doctype html><html lang=en><title>Connected</title><main><h1>Connected</h1></main></html>");
    } else {
      answer.statusCode = url.pathname === "/favicon.ico" ? 204 : 404;
      answer.end();
    }
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  back = `http://127.0.0.1:${server.address().port}`;
  return { server, back, codes };
}

/// Flow 1 in the browser: an invited user chooses a password, connects an
/// agent, which calls a tool, and looks at what it did.
async function agentPages() {
  await go("/users");
  await run(`document.querySelector("#email").value = "sam@a.example"`);
  await click("Invite");
  const link = await run(`document.querySelector("input.copy")?.value`);
  if (!link) throw new Error("the dashboard made no link");
  const app = new URL(link).origin;
  await goTo(link);
  await check("choose a password", false);
  await run(`(() => {
    for (const name of ["new", "again"]) document.querySelector(\`input[name=\${name}]\`).value = "kettle-lamp-orbit";
    document.querySelector("form").requestSubmit();
  })()`);
  await settle();

  const agent = await agentServer();
  try {
    const verifier = randomBytes(32).toString("base64url");
    const challenge = createHash("sha256").update(verifier).digest("base64url");
    const asked = new URL(`${app}/oauth/authorize`);
    for (const [name, value] of Object.entries({
      response_type: "code",
      client_id: `${agent.back}/client.json`,
      redirect_uri: `${agent.back}/callback`,
      code_challenge: challenge,
      code_challenge_method: "S256",
      scope: "orders:read orders:write",
      state: "checking",
      resource: `${app}/mcp`,
    })) {
      asked.searchParams.set(name, value);
    }
    await goTo(asked.href);
    await check("consent", false);
    await click("Connect");
    const code = agent.codes.at(-1);
    if (!code) throw new Error("the consent screen did not send the browser back");
    const token = await fetch(`${app}/oauth/token`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({
        grant_type: "authorization_code",
        code,
        redirect_uri: `${agent.back}/callback`,
        code_verifier: verifier,
        client_id: `${agent.back}/client.json`,
        resource: `${app}/mcp`,
      }),
    }).then((answer) => answer.json());
    if (!token.access_token) throw new Error(`no token: ${JSON.stringify(token)}`);
    for (const name of ["prices.list", "orders.list"]) {
      const called = await fetch(`${app}/mcp`, {
        method: "POST",
        headers: {
          authorization: `Bearer ${token.access_token}`,
          "content-type": "application/json",
          accept: "application/json, text/event-stream",
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: {} } }),
      });
      if (called.status !== 200) throw new Error(`${name}: ${called.status} ${await called.text()}`);
    }
    await pause(1500);
    await goTo(`${app}/auth/agents`);
    const shown = await run(`document.body.textContent`);
    if (!shown.includes("List products and their prices.")) throw new Error(`the page shows no calls: ${shown}`);
    await check("connected agents", false);
    await go("/");
    await shows("the overview lists the user", `document.querySelector("main").textContent.includes("Users active recently") && [...document.querySelectorAll("tbody th")].some((one) => one.textContent === "sam@a.example")`);
    await shows("the overview lists the agent", `[...document.querySelectorAll("tbody th")].some((one) => one.textContent === "Checking agent")`);
    await check("overview, with who is active");
    await goTo(`${app}/auth/account`);
    await check("account", false);
  } finally {
    agent.server.close();
  }
}

/// What axe-core does not look for.
async function shows(what, expression) {
  if (await run(expression)) return;
  failures++;
  console.log(`FAIL  ${what}`);
}

try {
  await send("Page.enable");
  await send("Runtime.enable");
  await send("Log.enable");
  await send("WebAuthn.enable");
  await send("WebAuthn.addVirtualAuthenticator", {
    options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true },
  });

  await go("/");
  await check("first admin");
  await run(`document.querySelector("#code").value = ${JSON.stringify(started.code)}`);
  await click("Continue");
  await run(`document.querySelector("#name").value = "checker"`);
  await check("first admin, passkey step");
  await click("Create a passkey");

  // Something to show on each screen.
  await go("/users");
  await run(`document.querySelector("#email").value = "kim@a.example"`);
  await click("Invite");
  await go("/endpoints?name=orders.simulate");
  await run(`document.querySelector(".call input[type=number]").value = "3"`);
  await click("Call");

  // The writer stores sums every few seconds.
  await pause(6000);
  await go("/");
  await check("overview");
  await shows("the card opens the app in a new tab", `document.querySelector("a.card-app")?.target === "_blank" && document.querySelector("a.card-app").search === "?theme=system"`);
  await shows("each picture opens the app its way", `[...document.querySelectorAll(".pictures a")].every((one) => one.target === "_blank" && one.search === "?theme=" + one.parentElement.textContent.toLowerCase())`);
  await shows("the card's pictures load", `[...document.querySelectorAll(".pictures img")].every((one) => one.complete && one.naturalWidth > 0)`);
  // axe says nothing of a chart that draws nothing.
  const empty = await run(`[...document.querySelectorAll(".chart svg")].filter((one) => !one.querySelector(".mark, .line[d]") || !one.querySelector(".grid")).length`);
  const drawn = await run(`document.querySelectorAll(".chart svg").length`);
  // Nothing may have failed or been refused, so that chart can be without marks.
  // Calls and times at least: a chart of nothing is left out.
  if (drawn < 2 || empty > 0) {
    failures++;
    console.log(`FAIL  overview: ${drawn} charts, ${empty} of them empty`);
  }
  await run(`document.querySelectorAll("details").forEach((one) => (one.open = true))`);
  await check("overview, with the numbers");
  await go("/?since=30d");
  await check("overview, 30 days");
  await go("/endpoints");
  await check("endpoints");
  await go("/endpoints?name=orders.create");
  await check("one endpoint");
  await go("/endpoints?name=orders.simulate");
  await run(`document.querySelector(".call input[type=number]").value = "3"`);
  await click("Call");
  await check("one endpoint, with an answer");
  // The writer adds calls up every few seconds.
  await pause(6000);
  await go("/endpoints?name=orders.simulate&since=24h");
  await shows("the endpoint has charts", `document.querySelectorAll(".chart svg .mark").length > 0`);
  await check("one endpoint, over time");
  await click("Edit as JSON");
  await check("one endpoint, as JSON");
  await go("/data");
  await check("data");
  for (const tab of ["query", "migrations", "snapshots"]) {
    await go(`/data?tab=${tab}`);
    await shows(`the ${tab} tab is the current one`, `document.querySelector('.tabs a[aria-current="page"]')?.textContent.toLowerCase() === "${tab}"`);
    await check(`data, ${tab}`);
  }
  // The editor: completion, colors, running and undoing.
  await go("/data?tab=query");
  const typed = async (text) => {
    for (const letter of text) await send("Input.insertText", { text: letter });
    await pause(150);
  };
  const value = () => run(`document.querySelector("#sql").value`);
  const offered = () => run(`[...document.querySelectorAll(".sql-offers li")].map((one) => one.textContent).join()`);
  await run(`document.querySelector("#sql").focus()`);
  await typed("select * from prod");
  await shows("a table is offered", `[...document.querySelectorAll(".sql-offers li")].some((one) => one.textContent === "products")`);
  await check("the editor, offering");
  // Tabbing through the page closed the list.
  await run(`(() => { const one = document.querySelector("#sql"); one.focus(); one.setSelectionRange(one.value.length, one.value.length); })()`);
  await typed("u");
  await key("Tab", "Tab", 9);
  await typed(" where pri");
  await shows("a column of the named table is offered first", `document.querySelector(".sql-offers li")?.textContent === "price"`);
  await key("Enter", "Enter", 13);
  if ((await value()) !== "select * from products where price") {
    failures++;
    console.log(`FAIL  completion wrote ${await value()}`);
  }
  await typed(" > 'x' -- why");
  await shows("it is colored", `["keyword", "name", "string", "comment"].every((kind) => document.querySelector(".sql-" + kind))`);
  await key("Escape", "Escape", 27);
  await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, modifiers: 2 });
  await pause(900);
  await shows("Ctrl and Enter runs it", `document.querySelector("#sql-recent").options.length === 2`);
  await key("Tab", "Tab", 9);
  await shows("Tab leaves the editor", `document.activeElement.id !== "sql"`);
  await go("/data?table=products");
  await check("one table");
  // The server looks, sorts and filters.
  const firsts = () => run(`[...document.querySelectorAll(".datatable tbody tr")].map((row) => row.cells[0].textContent).join()`);
  const type = async (selector, text) => {
    await run(`(() => { const one = document.querySelector(${JSON.stringify(selector)}); one.value = ${JSON.stringify(text)}; one.dispatchEvent(new Event("input")); })()`);
    await pause(900);
  };
  await click("sku");
  await click("sku");
  await pause(600);
  await shows("the server sorts the rows", `document.querySelector(".datatable tbody tr").cells[0].textContent === "B2"`);
  await click("Filter columns");
  await type('input[aria-label="Filter sku"]', "b");
  await shows("the server filters and keeps the order", `document.querySelectorAll(".datatable tbody tr").length === 1`);
  await type('input[aria-label="Filter sku"]', "");
  await type(".datatable .tools input", "nothing like this");
  await shows("a search says that nothing matches", `document.querySelector(".datatable").textContent.includes("Nothing matches.")`);
  await type(".datatable .tools input", "");
  await click("Full screen");
  await shows("a table can take the window", `document.querySelector(".datatable").classList.contains("full")`);
  await check("one table, full screen");
  await key("Escape", "Escape", 27);
  await shows("Escape leaves full screen", `!document.querySelector(".datatable").classList.contains("full")`);
  // In the browser, for tables that have all their rows.
  await go("/endpoints");
  await click("Name");
  await click("Name");
  await shows("a table sorts itself", `document.querySelector(".datatable tbody tr").cells[0].textContent > [...document.querySelectorAll(".datatable tbody tr")].at(-1).cells[0].textContent`);
  // Five endpoints are few, and the theme's contrasts are not.
  await shows("a small table has no search", `!document.querySelector(".datatable .tools")`);
  await go("/theme");
  await type(".datatable .tools input", "links");
  await shows("a table searches itself", `[...document.querySelectorAll(".datatable tbody tr")].filter((row) => !row.hidden).length === 2`);
  await go("/logs");
  await click("Took");
  await pause(600);
  await shows("the logs sort on the server", `document.querySelector('th[aria-sort="ascending"]')?.textContent.includes("Took")`);
  await go("/audit");
  await type(".datatable .tools input", "invite");
  await shows("the audit trail searches on the server", `document.querySelectorAll(".datatable tbody tr").length >= 1 && [...document.querySelectorAll(".datatable tbody tr")].every((row) => row.textContent.includes("invite"))`);
  await go("/data?table=products");
  await click("Edit the row sku A1");
  await check("one table, changing a row");
  await go("/users");
  await check("users");
  await go("/agents");
  await shows("the menu says Agents", `document.querySelector('nav a[href="/agents"]').textContent === "Agents"`);
  await check("agents");
  await run(`document.querySelector("#token-name").value = "laptop"`);
  await click("Make a token");
  await check("agents, with a new token");
  await go("/settings");
  await shows("the app's metrics can be chosen", `!!document.querySelector("#kpi-conversion")`);
  await run(`(() => {
    for (const name of ["conversion", "purchase", "total_spend"]) document.querySelector("#kpi-" + name).click();
    for (const step of ["page views", "sign_in_clicked", "conversion"]) {
      const add = document.querySelector("#funnel-add");
      add.value = step;
      add.dispatchEvent(new Event("change"));
    }
    document.querySelector("#currency").value = "eur";
  })()`);
  await click("Save the KPIs");
  await pause(600);
  await go("/settings");
  await shows("the choice is kept", `document.querySelector("#kpi-total_spend").checked && document.querySelector("#currency").value === "EUR" && document.querySelectorAll(".funnel-steps li").length === 3`);
  await check("settings");
  // As the server stores what the app records.
  const sums = new DatabaseSync(join(folder, "data", "metrics.db"), { timeout: 5000 });
  const hour = Math.floor(Date.now() / 3_600_000);
  const add = sums.prepare("INSERT INTO sums VALUES (?, ?, ?, ?, ?)");
  add.run(hour, "conversion", "{}", 3, 3);
  add.run(hour - 5, "conversion", "{}", 2, 2);
  add.run(hour, "total_spend", "{}", 3, 1250);
  add.run(hour, "sign_in_clicked", "{}", 4, 4);
  add.run(hour, "purchase", '{"sku":"A1"}', 2, 7);
  add.run(hour, "purchase", '{"sku":"B2"}', 1, 1);
  sums.close();
  await go("/?since=24h");
  await shows("the last hour has the key metrics", `document.querySelector("main").textContent.includes("Key metrics since") && document.querySelector("main").textContent.includes("€12.50")`);
  await shows("the funnel has its steps", `document.querySelectorAll(".funnel li").length === 3 && document.querySelector(".funnel li:last-child").textContent.includes("5, 125.0% of the step before")`);
  await shows("each KPI has a chart", `[...document.querySelectorAll(".chart h3")].filter((one) => one.textContent.includes("the last 24 hours")).length === 3`);
  await shows("a label has its totals", `document.querySelector("main").textContent.includes("Items ordered by sku") && [...document.querySelectorAll("tbody th")].some((one) => one.textContent === "A1")`);
  await check("overview, with KPIs");
  await go("/alerts");
  await check("alerts, without rules");
  await run(`(() => {
    document.querySelector("#alert-name").value = "Many errors";
    document.querySelector("#alert-number").value = "5";
  })()`);
  await click("Add the rule");
  await check("alerts, with a rule");
  await click("Edit Many errors");
  await check("alerts, changing a rule");
  // As the server's thread does when the rule matches.
  const alerts = new DatabaseSync(join(folder, "data", "alerts.db"), { timeout: 5000 });
  alerts
    .prepare("INSERT INTO alerts (rule, name, started, worst) SELECT id, name, ?, 12 FROM alert_rules")
    .run(Date.now() - 60_000);
  alerts.close();
  await go("/alerts");
  await shows("the rule is firing", `document.querySelector("td strong.bad")?.textContent.startsWith("Firing since")`);
  await shows("the menu has the number", `document.querySelector('nav a[href="/alerts"]').textContent === "Alerts (1)"`);
  await check("alerts, firing");
  await go("/");
  await shows("the overview names the alert", `document.querySelector(".attention")?.textContent.includes("Alert: Many errors is firing.")`);
  await check("overview, with an alert");
  await go("/theme");
  await check("theme");
  await go("/logs");
  await check("logs");
  await go("/metrics");
  await check("metrics");
  await go("/audit");
  await check("audit trail");
  await go("/admins");
  await check("admins");
  await agentPages();
  await go("/nothing");
  await check("a screen that does not exist");
  await click("Sign out");
  await check("sign in");
} catch (error) {
  console.error(error.message);
  failures += 1;
}
if (browserSaid.length) {
  console.log("The browser said:");
  for (const line of browserSaid) console.log(`        ${line}`);
  failures += browserSaid.length;
}
console.log(failures ? `${failures} problems` : "No problems");
socket.close();
await stop(failures ? 1 : 0);
