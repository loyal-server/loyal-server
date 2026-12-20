// A small SQL editor: a text field, with a colored copy of its text behind it,
// line numbers, and the names of tables and columns as one types. The field
// stays a plain one, so that typing, selecting, undo and screen readers work as
// anywhere.
import { fill, h } from "./dom.ts";

export interface Named {
  name: string;
  columns: { name: string }[];
}

const KEYWORDS = (
  "ABORT ALL AND AS ASC BEGIN BETWEEN BY CASE CAST COLLATE COMMIT CONFLICT CREATE CROSS CURRENT_DATE CURRENT_TIME " +
  "CURRENT_TIMESTAMP DEFAULT DELETE DESC DISTINCT DO ELSE END ESCAPE EXCEPT EXISTS FILTER FROM FULL GLOB GROUP HAVING IN " +
  "INNER INSERT INTERSECT INTO IS ISNULL JOIN LEFT LIKE LIMIT NATURAL NOT NOTHING NOTNULL NULL OFFSET ON OR ORDER OUTER " +
  "OVER PARTITION PRAGMA RECURSIVE REPLACE RETURNING RIGHT ROLLBACK SELECT SET THEN UNION UPDATE USING VALUES WHEN WHERE " +
  "WINDOW WITH"
).split(" ");
const FUNCTIONS = "abs avg coalesce count date datetime ifnull instr json_extract length lower max min nullif round strftime substr sum total trim upper".split(" ");
/// At most this many are offered.
const MOST = 8;

/// Words, strings, quoted names, numbers and comments. It only reads as much as
/// coloring needs, so what is not finished runs to the end.
const TOKENS = /(--[^\n]*|\/\*[\s\S]*?(?:\*\/|$))|('(?:[^']|'')*'?)|("(?:[^"]|"")*"?|`[^`]*`?|\[[^\]]*\]?)|(\b\d+(?:\.\d+)?\b)|([A-Za-z_]\w*)/g;

function colored(text: string, names: Set<string>): Node[] {
  const found: Node[] = [];
  let done = 0;
  for (const token of text.matchAll(TOKENS)) {
    const [whole, comment, string, quoted, number, word] = token;
    const kind = comment
      ? "comment"
      : string
        ? "string"
        : quoted
          ? "name"
          : number
            ? "number"
            : KEYWORDS.includes(word!.toUpperCase())
              ? "keyword"
              : names.has(word!.toLowerCase())
                ? "name"
                : null;
    if (!kind) continue;
    found.push(document.createTextNode(text.slice(done, token.index)), h("span", { class: `sql-${kind}` }, whole));
    done = token.index + whole.length;
  }
  // The last line has height only with something in it.
  found.push(document.createTextNode(`${text.slice(done)} `));
  return found;
}

/// What can follow `before`: names of the tables that the query names first,
/// then other names and keywords.
function offers(text: string, before: string, tables: Named[]): string[] {
  const [, table, typed] = /(?:\b([A-Za-z_]\w*)\.)?([A-Za-z_]\w*)?$/.exec(before)!;
  const columns = (one: Named) => one.columns.map((column) => column.name);
  const prefix = (typed ?? "").toLowerCase();
  const of = table ? tables.find((one) => one.name.toLowerCase() === table.toLowerCase()) : undefined;
  if (!of && !prefix) return [];
  const words = new Set(text.toLowerCase().match(/[a-z_]\w*/g));
  const named = tables.filter((one) => words.has(one.name.toLowerCase()));
  const all = of
    ? columns(of)
    : [...named.flatMap(columns), ...tables.map((one) => one.name), ...tables.flatMap(columns), ...KEYWORDS, ...FUNCTIONS];
  const found = new Map<string, string>();
  for (const one of all) {
    const lower = one.toLowerCase();
    if (lower.startsWith(prefix) && lower !== prefix && !found.has(lower)) found.set(lower, one);
  }
  return [...found.values()].slice(0, MOST);
}

export function sqlEditor(id: string, tables: Named[], run: () => void) {
  const names = new Set(tables.flatMap((one) => [one.name, ...one.columns.map((column) => column.name)]).map((name) => name.toLowerCase()));
  const field = h("textarea", {
    id,
    rows: 8,
    wrap: "off",
    spellcheck: "false",
    autocapitalize: "off",
    autocomplete: "off",
    "aria-describedby": `${id}-hint`,
    "aria-controls": `${id}-offers`,
  });
  const colors = h("pre", { class: "sql-colors", "aria-hidden": "true" });
  const numbers = h("pre", { class: "sql-numbers", "aria-hidden": "true" });
  const list = h("ul", { class: "sql-offers", id: `${id}-offers`, role: "listbox", "aria-label": "Completions" });
  const told = h("span", { class: "hidden", "aria-live": "polite" });
  let found: string[] = [];
  let chosen = 0;

  const scroll = () => {
    colors.scrollTop = numbers.scrollTop = field.scrollTop;
    colors.scrollLeft = field.scrollLeft;
  };
  const draw = () => {
    fill(colors, colored(field.value, names));
    numbers.textContent = field.value.split("\n").map((_, at) => at + 1).join("\n") + "\n ";
    scroll();
  };
  const close = () => {
    found = [];
    list.hidden = true;
    field.removeAttribute("aria-activedescendant");
    told.textContent = "";
  };
  const mark = () => {
    [...list.children].forEach((item, at) => item.setAttribute("aria-selected", String(at === chosen)));
    field.setAttribute("aria-activedescendant", `${id}-offer-${chosen}`);
    told.textContent = `${found[chosen]}, ${chosen + 1} of ${found.length}`;
  };
  const take = (at: number) => {
    const typed = /\w*$/.exec(field.value.slice(0, field.selectionStart))![0];
    field.focus();
    field.setSelectionRange(field.selectionStart - typed.length, field.selectionStart);
    // Unlike setting the value, this can be undone.
    if (!document.execCommand("insertText", false, found[at]!)) field.setRangeText(found[at]!, field.selectionStart, field.selectionEnd, "end");
    close();
    draw();
  };
  const offer = (asked: boolean) => {
    const before = field.value.slice(0, field.selectionStart);
    found = field.selectionStart === field.selectionEnd ? offers(field.value, before, tables) : [];
    // Also everything, when asked for after nothing.
    if (!found.length && asked) found = tables.map((one) => one.name).slice(0, MOST);
    if (!found.length) return close();
    chosen = 0;
    fill(
      list,
      found.map((one, at) => {
        const item = h("li", { role: "option", id: `${id}-offer-${at}` }, one);
        item.addEventListener("pointerdown", (event) => {
          event.preventDefault();
          take(at);
        });
        return item;
      }),
    );
    // Lines do not wrap and letters are all as wide, so the place is known.
    const lines = before.split("\n");
    list.style.left = `min(${lines.at(-1)!.length}ch, 100% - 14rem)`;
    list.style.top = `calc(${lines.length} * 1.5em + 0.6rem * var(--pad) - ${field.scrollTop}px)`;
    list.hidden = false;
    mark();
  };

  field.addEventListener("input", (event) => {
    draw();
    if ((event as InputEvent).inputType?.startsWith("insertText") || (event as InputEvent).inputType?.startsWith("delete")) offer(false);
    else close();
  });
  field.addEventListener("scroll", scroll);
  field.addEventListener("blur", close);
  field.addEventListener("pointerdown", close);
  field.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      close();
      return run();
    }
    if (event.key === " " && event.ctrlKey) {
      event.preventDefault();
      return offer(true);
    }
    // Without an open list, every key does what it does anywhere: Tab leaves.
    if (list.hidden) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      chosen = (chosen + (event.key === "ArrowDown" ? 1 : found.length - 1)) % found.length;
      mark();
    } else if ((event.key === "Enter" || event.key === "Tab") && !event.shiftKey) {
      event.preventDefault();
      take(chosen);
    } else if (event.key === "Escape") {
      event.preventDefault();
      close();
    } else if (["ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"].includes(event.key)) {
      close();
    }
  });
  list.hidden = true;
  draw();
  return {
    node: h("div", { class: "sql-editor" }, numbers, h("div", { class: "sql-field" }, colors, field, list), told),
    field,
    set(text: string) {
      field.value = text;
      close();
      draw();
    },
  };
}
