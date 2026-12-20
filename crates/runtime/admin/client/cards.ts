// Each part of a screen is a card, so that one is easy to tell from the next.
import { h } from "./dom.ts";

/// Makes a card of each heading with what follows it, and of each section. What
/// comes before the first stays above them. A screen without any is one card.
export function cards(content: Node[]): Node[] {
  // A screen that laid itself out.
  if (content.some((node) => node instanceof Element && node.classList.contains("cards"))) return content;
  const lead: Node[] = [];
  const found: HTMLElement[] = [];
  let current: HTMLElement | null = null;
  for (const node of content) {
    const tag = node instanceof HTMLElement ? node.tagName : "";
    if (tag === "H2") {
      current = h("section", { class: "card" }, node);
      found.push(current);
    } else if (tag === "SECTION") {
      (node as HTMLElement).classList.add("card");
      found.push(node as HTMLElement);
      current = null;
    } else if (current) {
      current.append(node);
    } else {
      lead.push(node);
    }
  }
  if (!found.length) return [h("div", { class: "cards" }, h("section", { class: "card" }, lead))];
  return [...lead, h("div", { class: "cards" }, found)];
}
