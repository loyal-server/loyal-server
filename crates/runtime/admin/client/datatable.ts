// The one table of the dashboard: a search, a filter for each column, sorting,
// pages, and the whole window. A table with all its rows does these itself. One
// with more on the server asks for them.
import { h } from "./dom.ts";

export interface Look {
  search: string;
  /// By the server's name of the column.
  filters: Record<string, string>;
  sort: string;
  desc: boolean;
  page: number;
}

export interface Remote {
  /// The server's name of each column, where it can sort and filter by it.
  keys: ({ sort?: string; filter?: string } | null)[];
  more: boolean;
  load: (look: Look) => Promise<{ rows: Node[]; more: boolean }>;
}

/// The API's parameters for what is looked for.
export function lookQuery(look: Look): Record<string, string> {
  const filters = Object.fromEntries(Object.entries(look.filters).map(([name, text]) => [`f.${name}`, text]));
  return { search: look.search, sort: look.sort, desc: look.desc ? "1" : "", page: String(look.page), ...filters };
}

/// Rows of a page, where the table has all of them.
const SIZE = 25;
/// So few are seen at once, so a table with no more needs no search or buttons.
const FEW = 5;

/// What somebody chose, so that it stays when the screen is drawn again.
const chosen = new Map<string, Look>();

/// What a cell says, also when it is a field.
function said(cell: Element | undefined): string {
  if (!cell) return "";
  const field = cell.querySelector<HTMLInputElement | HTMLSelectElement>("input, select, textarea");
  if (!field) return cell.textContent ?? "";
  return field instanceof HTMLSelectElement ? (field.selectedOptions[0]?.textContent ?? "") : field.value;
}

const UNITS: Record<string, number> = { ms: 1, s: 1000, B: 1, kB: 1024, MB: 1024 ** 2, GB: 1024 ** 3, "%": 1 };

/// Numbers by their size, with their units, and anything else by its letters.
function compare(one: string, other: string): number {
  const number = (text: string) => {
    const found = /^(-?\d[\d,]*(?:\.\d+)?)(?: ?(ms|s|B|kB|MB|GB|%))?$/.exec(text.trim());
    return found ? Number(found[1]!.replaceAll(",", "")) * (UNITS[found[2] ?? ""] ?? 1) : null;
  };
  const [a, b] = [number(one), number(other)];
  if (a !== null && b !== null) return a - b;
  return one.localeCompare(other, "en", { numeric: true });
}

let ids = 0;

export function dataTable(caption: string, head: string[], rows: Node[], numeric: number[], remote?: Remote): HTMLElement {
  const key = `${location.pathname}${location.search} ${caption}`;
  const look: Look = chosen.get(key) ?? { search: "", filters: {}, sort: "", desc: false, page: 0 };
  chosen.set(key, look);
  const id = `table-${++ids}`;
  // A column of buttons has nothing to sort or look for.
  const columns = head.map((name, at) => {
    if (name === "Change" || name === "") return { sort: undefined, filter: undefined };
    return remote ? (remote.keys[at] ?? { sort: undefined, filter: undefined }) : { sort: String(at), filter: String(at) };
  });

  const body = h("tbody", {}, rows);
  const all = [...rows] as HTMLTableRowElement[];
  let more = remote?.more ?? false;
  const told = h("span", { class: "hint", "aria-live": "polite" });
  const previous = h("button", { type: "button", class: "small" }, "Previous page");
  const next = h("button", { type: "button", class: "small" }, "Next page");
  const pager = h("p", { class: "pager" }, previous, next, told);

  const paged = (last: boolean, count: string) => {
    previous.disabled = look.page === 0;
    next.disabled = last;
    previous.hidden = next.hidden = look.page === 0 && last;
    told.textContent = count;
  };

  const here = () => {
    const found = all.filter((row) => {
      const cells = [...row.cells].map((cell) => said(cell).toLowerCase());
      const search = look.search.toLowerCase();
      if (search && !cells.some((text) => text.includes(search))) return false;
      return Object.entries(look.filters).every(([at, text]) => (cells[Number(at)] ?? "").includes(text.toLowerCase()));
    });
    if (look.sort !== "") {
      const at = Number(look.sort);
      found.sort((one, other) => compare(said(one.cells[at]), said(other.cells[at])) * (look.desc ? -1 : 1));
    }
    const pages = Math.max(1, Math.ceil(found.length / SIZE));
    look.page = Math.min(look.page, pages - 1);
    const shown = new Set(found.slice(look.page * SIZE, (look.page + 1) * SIZE));
    // All stay in the table, in order, so that what was typed in them stays.
    const rest = all.filter((row) => !found.includes(row));
    for (const row of [...found, ...rest]) {
      row.hidden = !shown.has(row);
      body.append(row);
    }
    const searched = look.search || Object.keys(look.filters).length;
    paged(look.page >= pages - 1, pages > 1 ? `Page ${look.page + 1} of ${pages}, ${found.length} rows` : searched ? `${found.length} of ${all.length} rows` : "");
  };

  let asked = 0;
  const there = async () => {
    const number = ++asked;
    told.textContent = "Looking…";
    try {
      const found = await remote!.load(look);
      // An older answer can come after a newer one.
      if (number !== asked) return;
      more = found.more;
      body.replaceChildren(...found.rows);
      paged(!more, found.rows.length ? (look.page || more ? `Page ${look.page + 1}` : "") : "Nothing matches.");
    } catch (error) {
      if (number === asked) told.textContent = error instanceof Error ? error.message : "That did not work";
    }
  };

  let waiting: ReturnType<typeof setTimeout> | undefined;
  const update = (soon = false) => {
    if (!remote) return here();
    clearTimeout(waiting);
    // Not for each letter that somebody types.
    waiting = setTimeout(there, soon ? 0 : 300);
  };
  previous.addEventListener("click", () => {
    look.page = Math.max(0, look.page - 1);
    update(true);
  });
  next.addEventListener("click", () => {
    look.page += 1;
    update(true);
  });

  const headers = head.map((name, at) => {
    const by = columns[at]!.sort;
    const th = h("th", { scope: "col", class: numeric.includes(at) ? "number" : null });
    if (by === undefined) {
      th.textContent = name;
      return th;
    }
    const button = h("button", { type: "button", class: "sort" }, name);
    button.addEventListener("click", () => {
      // Up, then down, then as it came.
      if (look.sort !== by) Object.assign(look, { sort: by, desc: false });
      else if (!look.desc) look.desc = true;
      else Object.assign(look, { sort: "", desc: false });
      look.page = 0;
      marks();
      update(true);
    });
    th.append(button);
    return th;
  });
  const marks = () =>
    headers.forEach((th, at) => {
      if (columns[at]!.sort !== undefined && look.sort === columns[at]!.sort) th.setAttribute("aria-sort", look.desc ? "descending" : "ascending");
      else th.removeAttribute("aria-sort");
    });

  const filters = h(
    "tr",
    { class: "column-filters" },
    head.map((name, at) => {
      const by = columns[at]!.filter;
      if (by === undefined) return h("td", {});
      const input = h("input", { "aria-label": `Filter ${name}`, value: look.filters[by] ?? "", size: 8, spellcheck: "false" });
      input.addEventListener("input", () => {
        if (input.value) look.filters[by] = input.value;
        else delete look.filters[by];
        look.page = 0;
        update();
      });
      return h("td", {}, input);
    }),
  );
  filters.hidden = !Object.keys(look.filters).length;

  const search = h("input", { id: `${id}-search`, type: "search", value: look.search, spellcheck: "false" });
  search.addEventListener("input", () => {
    look.search = search.value;
    look.page = 0;
    update();
  });
  if (!remote && rows.length <= FEW) filters.hidden = true;
  const narrow = h("button", { type: "button", class: "small", "aria-expanded": String(!filters.hidden) }, "Filter columns");
  narrow.addEventListener("click", () => {
    filters.hidden = !filters.hidden;
    narrow.setAttribute("aria-expanded", String(!filters.hidden));
    filters.querySelector("input")?.focus();
  });
  const full = h("button", { type: "button", class: "small", "aria-pressed": "false" }, "Full screen");
  // Wherever the focus is, since not every browser gives it to a clicked button.
  const escape = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    whole(false);
    full.focus();
  };
  const whole = (on: boolean) => {
    if (on) document.addEventListener("keydown", escape);
    else document.removeEventListener("keydown", escape);
    place.classList.toggle("full", on);
    full.setAttribute("aria-pressed", String(on));
    full.textContent = on ? "Leave full screen" : "Full screen";
  };
  full.addEventListener("click", () => whole(!place.classList.contains("full")));

  const small = !remote && rows.length <= FEW;
  // What was looked for when it had more could not be taken back.
  if (small) Object.assign(look, { search: "", filters: {}, page: 0 });
  const place: HTMLDivElement = h(
    "div",
    { class: "datatable" },
    small
      ? null
      : h(
          "p",
          { class: "tools" },
          h("label", { for: `${id}-search` }, "Search", h("span", { class: "hidden" }, ` ${caption}`)),
          search,
          narrow,
          full,
        ),
    h("div", { class: "wide" }, h("table", {}, h("caption", { class: "hidden" }, caption), h("thead", {}, h("tr", {}, headers), filters), body)),
    pager,
  );
  marks();
  if (!remote) here();
  // What was looked for before this was drawn again.
  else if (look.search || look.sort || look.page || Object.keys(look.filters).length) there();
  else paged(!more, more ? "Page 1" : "");
  return place;
}
