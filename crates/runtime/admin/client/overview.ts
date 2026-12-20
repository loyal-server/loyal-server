// What a person checks first: is the server well, how busy is it, and how has
// that changed.
import { get, type News, type State } from "./api.ts";
import { count as badge } from "./alerts.ts";
import { chart } from "./chart.ts";
import { fill, h, nodes } from "./dom.ts";
import { bytes, count, milliseconds, sinceSelect, span, table } from "./format.ts";
import { link, navigate, withQuery } from "./router.ts";

interface Step {
  startMs: number;
  calls: number;
  errors: number;
  refused: number;
  p50Ms: number | null;
  p95Ms: number | null;
}

interface Top {
  name: string;
  value: number;
}

interface Attention {
  kind: "security" | "alert" | "dropped" | "errors" | "limits";
  /// Of the alert's rule.
  name?: string;
  count: number;
  calls?: number;
  where?: string;
}

interface Overview {
  startedMs: number;
  nowMs: number;
  dataBytes: number;
  lastHour?: { views: number; calls: number; errors: number; refused: number; limits: number; dropped: number };
  users?: { accounts: number; invited: number; disabled: number };
  admins: number;
  attention: Attention[];
  charts?: { series: Step[]; top: { calls: Top[]; slow: Top[]; errors: Top[] } };
}

const TIMES = ["1h", "24h", "7d", "30d"];
/// How often the page reads the numbers again.
const AGAIN = 60_000;

function fact(name: string, ...value: (Node | string)[]): Node[] {
  return [h("dt", {}, name), h("dd", {}, ...value)];
}

/// Such as "0.1.0, released 2026-12-18, 12 days ago".
function runtime(state: State, nowMs: number): string {
  if (!state.released) return state.runtime;
  const days = Math.floor((nowMs - Date.parse(state.released)) / 86_400_000);
  const age = days < 1 ? "today" : days === 1 ? "1 day ago" : `${count(days)} days ago`;
  return `${state.runtime}, released ${state.released}, ${age}`;
}

/// Every app must be rebuilt to get a fix, so its operators must hear of it.
function news(news: News | null): Node[] {
  if (!news) return [];
  if (!news.problems.length) {
    return news.newer ? [h("p", {}, `Version ${news.newer} of the runtime is out.`)] : [];
  }
  const fix = news.newer ? `Rebuild with version ${news.newer}.` : "No release fixes it yet.";
  const named = news.problems.length === 1 ? "a known security problem" : `${news.problems.length} known security problems`;
  return [
    h(
      "section",
      { class: "bad", role: "alert" },
      h("p", {}, h("strong", {}, `This runtime has ${named}.`), " ", fix),
      h(
        "ul",
        {},
        news.problems.map((problem) =>
          h("li", {}, problem.url?.startsWith("https://") ? h("a", { href: problem.url, rel: "noreferrer" }, problem.id) : problem.id, `: ${problem.summary}`),
        ),
      ),
    ),
  ];
}

function words({ kind, count: number, calls, name }: Attention): string {
  const many = number !== 1;
  switch (kind) {
    case "security":
      return `This runtime has ${count(number)} known security ${many ? "problems, listed" : "problem, listed"} below.`;
    case "alert":
      return `Alert: ${name} is firing.`;
    case "dropped":
      return `${count(number)} ${many ? "entries" : "entry"} could not be recorded in the last hour.`;
    case "errors":
      return `${count(number)} of ${count(calls!)} calls failed in the last hour.`;
    case "limits":
      return `${count(number)} ${many ? "calls" : "call"} hit a limit in the last hour.`;
  }
}

/// Nothing, without anything that needs an admin.
function attention(found: Attention[]): Node | null {
  if (!found.length) return null;
  return h(
    "section",
    { class: "card" },
    h("h2", {}, "Attention"),
    h(
      "ul",
      { class: "attention" },
      found.map((one) => h("li", { class: "bad" }, words(one), one.where ? [" ", link(one.where, "Show")] : null)),
    ),
  );
}

function charts({ series, top }: NonNullable<Overview["charts"]>, since: string): Node[] {
  const times = series.map((step) => step.startMs);
  const of = (read: (step: Step) => number | null) => series.map(read);
  const list = (title: string, unit: string, found: Top[], show: (value: number) => string, errors = false) =>
    found.length
      ? h(
          "section",
          { class: "card" },
          h("h3", {}, title),
          table(
            title,
            ["Endpoint", unit],
            found.map((one) =>
              h(
                "tr",
                {},
                h("th", { scope: "row" }, link(withQuery("/logs", { endpoint: one.name, since, errors: errors ? "1" : "" }), one.name)),
                h("td", { class: "number" }, show(one.value)),
              ),
            ),
            [1],
          ),
        )
      : null;
  /// A chart of nothing is left out.
  const drawn = (id: string, what: Parameters<typeof chart>[1]) => {
    if (!what.series.some((one) => one.values.some((value) => value))) return null;
    const made = chart(id, what) as HTMLElement;
    made.classList.add("card");
    return made;
  };
  return [
    drawn("calls", { title: "Calls", form: "columns", times, show: count, series: [{ name: "Calls", kind: "calls", values: of((step) => step.calls) }] }),
    drawn("failures", {
      title: "Errors and refused calls",
      form: "columns",
      times,
      show: count,
      series: [
        { name: "Errors", kind: "errors", values: of((step) => step.errors) },
        { name: "Refused", kind: "refused", values: of((step) => step.refused) },
      ],
    }),
    drawn("times", {
      title: "Response time of endpoints",
      form: "lines",
      times,
      show: milliseconds,
      series: [
        { name: "Median", kind: "median", values: of((step) => step.p50Ms) },
        { name: "95th percentile", kind: "slow", values: of((step) => step.p95Ms) },
      ],
    }),
    list("Busiest", "Calls", top.calls, count),
    list("Slowest", "95th percentile", top.slow, milliseconds),
    list("Most errors", "Errors", top.errors, count, true),
  ].filter((one): one is HTMLElement => one !== null);
}


function content(state: State, found: Overview, who: Active | null, since: string): Node[] {
  const hour = found.lastHour;
  const facts: Node[] = [
    ...fact("App", `${state.app} ${state.version}`),
    ...fact("Runtime", runtime(state, found.nowMs)),
    ...fact("Environment", state.environment ?? "not named, treated as production"),
    ...fact("Running for", span(found.nowMs - found.startedMs)),
    ...fact("Data", bytes(found.dataBytes), " without snapshots"),
  ];
  if (found.users) {
    const { accounts, invited, disabled } = found.users;
    facts.push(...fact("Users", `${count(accounts)} accounts, ${count(invited)} invited, ${count(disabled)} disabled`));
  }
  facts.push(...fact("Admins", count(found.admins)));
  const lastHour =
    hour && found.charts
      ? h(
          "section",
          { class: "card" },
          h("h2", {}, "The last hour"),
          h(
            "ul",
            { class: "numbers" },
            h("li", {}, h("strong", {}, count(hour.views)), " page views"),
            h("li", {}, h("strong", {}, count(hour.calls)), " requests"),
            h("li", { class: hour.errors ? "bad" : null }, h("strong", {}, count(hour.errors)), " errors"),
            h("li", {}, h("strong", {}, count(hour.refused)), " refused"),
            h("li", {}, h("strong", {}, count(hour.limits)), " limits hit"),
          ),
          h("p", {}, link("/metrics", "Each endpoint"), " · ", link("/logs", "The last requests")),
        )
      : null;

  const select = sinceSelect("since", since, false);
  for (const option of [...select.options]) if (!TIMES.includes(option.value)) option.remove();
  select.addEventListener("change", () => navigate(withQuery("/", { since: select.value })));
  const problems = news(state.news);
  return nodes(
    attention(found.attention),
    problems.length ? h("section", { class: "card" }, problems) : null,
    lastHour,
    who ? active(who) : null,
    found.charts
      ? [
          h(
            "section",
            { class: "card row" },
            h("h2", {}, "Over time"),
            h("p", { class: "filters" }, h("label", { for: "since" }, "Show the last"), select),
          ),
          charts(found.charts, since),
        ]
      : null,
    h("section", { class: "card" }, h("h2", {}, "This server"), h("dl", { class: "facts" }, facts)),
  );
}

interface Active {
  users: { total: number; list: { email: string; browser: string; used: string }[] } | null;
  agents: { total: number; list: { name: string | null; email: string | null; calls: number; lastMs: number }[] } | null;
}

/// Who is using the app. Each card only if it has somebody in it.
function active({ users, agents }: Active): Node[] {
  const more = (total: number, shown: number) =>
    total > shown ? h("p", { class: "hint" }, `The last ${count(shown)} of ${count(total)}.`) : null;
  const found: Node[] = [];
  if (users?.list.length) {
    found.push(
      h(
        "section",
        { class: "card" },
        h("h2", {}, `Users active recently (${count(users.total)})`),
        h(
          "div",
          { class: "wide" },
          table(
            "Users active recently",
            ["User", "Browser", "Last used, to the hour"],
            users.list.map((one) => h("tr", {}, h("th", { scope: "row" }, one.email), h("td", {}, one.browser || "–"), h("td", {}, one.used))),
          ),
        ),
        more(users.total, users.list.length),
      ),
    );
  }
  if (agents?.list.length) {
    found.push(
      h(
        "section",
        { class: "card" },
        h("h2", {}, `Agents active recently (${count(agents.total)})`),
        h(
          "div",
          { class: "wide" },
          table(
            "Agents that called recently",
            ["Agent", "Of user", "Calls", "Last call"],
            agents.list.map((one) =>
              h(
                "tr",
                {},
                h("th", { scope: "row" }, one.name ?? "A disconnected agent"),
                h("td", {}, one.email ?? "–"),
                h("td", { class: "number" }, count(one.calls)),
                h("td", {}, `${new Date(one.lastMs).toISOString().slice(11, 16)} UTC`),
              ),
            ),
            [2],
          ),
        ),
        more(agents.total, agents.list.length),
      ),
    );
  }
  return found;
}

interface Card {
  url: string;
  onThisComputer: boolean;
  repository: string | null;
  pictures: ("light" | "dark")[];
}

/// Which app this is, as its users see it. A click on it opens the app.
function appCard(state: State, card: Card): Node {
  const outside = { target: "_blank", rel: "noopener noreferrer" };
  // Apps that load /_app/theme.js show what the link asks for, for that visit.
  const opened = (mode: string) => `${card.url}?theme=${mode}`;
  return h(
    "section",
    { class: "card" },
    h("h2", {}, h("a", { class: "card-app", href: opened("system"), ...outside }, state.app, h("span", { class: "hidden" }, ", opens in a new tab"))),
    h("p", {}, state.environment ?? "Environment not named, treated as production"),
    card.pictures.length
      ? h(
          "div",
          { class: "pictures" },
          card.pictures.map((mode) =>
            h(
              "figure",
              {},
              h(
                "a",
                { href: opened(mode), ...outside },
                h("img", { src: `/api/card/${mode}.png`, width: 320, height: 200, alt: `Open the app in ${mode}, in a new tab` }),
              ),
              h("figcaption", {}, mode === "light" ? "Light" : "Dark"),
            ),
          ),
        )
      : null,
    h("p", {}, h("code", {}, card.url), card.repository ? [" · ", h("a", { href: card.repository, ...outside }, "Source code")] : null),
    card.onThisComputer
      ? h("p", { class: "hint" }, "PUBLIC_URL is not set, so this reaches the app only from its own computer, or with its port forwarded.")
      : null,
  );
}

export async function overview(state: State): Promise<Node[]> {
  const asked = new URLSearchParams(location.search).get("since") ?? "";
  const since = TIMES.includes(asked) ? asked : "1h";
  const load = (background = false) =>
    Promise.all([
      get<Overview>(withQuery("/api/overview", { since }), background),
      get<Active>("/api/active", background).catch(() => null),
    ]);
  const place = h("div", { class: "contents" });
  // Outside of what is read again, so that the pictures stay.
  const [[found, who], card] = await Promise.all([load(), get<Card>("/api/card").catch(() => null)]);
  fill(place, content(state, found, who, since));
  const timer = setInterval(async () => {
    if (!place.isConnected) return clearInterval(timer);
    // Not while someone reads or types in it, since it would be replaced.
    if (document.hidden || place.contains(document.activeElement) || place.matches(":hover")) return;
    const read = await load(true).catch(() => null);
    if (!read || !place.isConnected) return;
    const [found, who] = read;
    const open = [...place.querySelectorAll("details[open]")].map((one) => one.getAttribute("data-key"));
    fill(place, content(state, found, who, since));
    badge(found.attention.filter((one) => one.kind === "alert").length);
    for (const key of open) place.querySelector(`details[data-key="${key}"]`)?.setAttribute("open", "");
  }, AGAIN);
  return [h("div", { class: "cards" }, card ? appCard(state, card) : null, place)];
}
