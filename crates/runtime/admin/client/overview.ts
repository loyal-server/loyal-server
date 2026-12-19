// What a person checks first: is the server well, and how busy is it.
import { get, type News, type State } from "./api.ts";
import { h, nodes } from "./dom.ts";
import { bytes, count, span } from "./format.ts";
import { link } from "./router.ts";

interface Overview {
  startedMs: number;
  nowMs: number;
  dataBytes: number;
  lastHour?: { calls: number; errors: number; refused: number; limits: number; dropped: number };
  users?: { accounts: number; invited: number; disabled: number };
  admins: number;
}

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

export async function overview(state: State): Promise<Node[]> {
  const found = await get<Overview>("/api/overview");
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
  const traffic: Node[] = hour
    ? nodes(
        h(
          "ul",
          { class: "numbers" },
          h("li", {}, h("strong", {}, count(hour.calls)), " requests"),
          h(
            "li",
            { class: hour.errors ? "bad" : null },
            h("strong", {}, count(hour.errors)),
            " errors",
            hour.errors ? [" ", link("/logs?errors=1&since=1h", "Show them")] : null,
          ),
          h("li", {}, h("strong", {}, count(hour.refused)), " refused"),
          h("li", {}, h("strong", {}, count(hour.limits)), " limits hit"),
        ),
        hour.dropped
          ? h(
              "p",
              { class: "bad" },
              `${count(hour.dropped)} entries could not be recorded, since the server was too busy or the disk full.`,
            )
          : null,
        h("p", {}, link("/metrics", "Each endpoint"), " · ", link("/logs", "The last requests")),
      )
    : [h("p", {}, "Nothing was recorded yet.")];
  return [...news(state.news), h("dl", { class: "facts" }, facts), h("h2", {}, "The last hour"), ...traffic];
}
