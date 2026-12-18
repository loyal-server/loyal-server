// Moves between screens without loading the page again.
import { h } from "./dom.ts";

export function navigate(href: string): void {
  history.pushState(null, "", href);
  dispatchEvent(new Event("navigate"));
}

/// A link to another screen of the dashboard.
export function link(href: string, ...text: (Node | string)[]): HTMLAnchorElement {
  const anchor = h("a", { href }, ...text);
  anchor.addEventListener("click", (event) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return;
    event.preventDefault();
    navigate(href);
  });
  return anchor;
}

/// The path with these values in its query, leaving out empty ones.
export function withQuery(path: string, values: Record<string, string>): string {
  const query = new URLSearchParams();
  for (const [name, value] of Object.entries(values)) if (value) query.set(name, value);
  const text = query.toString();
  return text ? `${path}?${text}` : path;
}
