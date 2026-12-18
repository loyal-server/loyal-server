// Builds elements from text. Nothing here, or anywhere in the dashboard, turns
// text into HTML: values from the app's data could otherwise run as scripts with
// an admin's rights. A test checks that no file uses innerHTML or the like.

export type Child = Node | string | number | null | undefined | false | Child[];
type Props = Record<string, string | number | boolean | null | undefined | ((event: Event) => void)>;

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Props = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (value === null || value === undefined || value === false) continue;
    if (typeof value === "function") {
      element.addEventListener(name.replace(/^on/, ""), value);
    } else if (value === true) {
      element.setAttribute(name, "");
    } else {
      element.setAttribute(name, String(value));
    }
  }
  for (const child of (children as unknown[]).flat(Infinity) as Child[]) {
    if (child === null || child === undefined || child === false) continue;
    element.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return element;
}

/// Replaces what `place` contains.
export function fill(place: Element, ...children: Child[]): void {
  place.replaceChildren();
  for (const child of (children as unknown[]).flat(Infinity) as Child[]) {
    if (child === null || child === undefined || child === false) continue;
    place.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
}

/// Nodes only, from children that can be empty.
export function nodes(...children: Child[]): Node[] {
  const all: Node[] = [];
  for (const child of (children as unknown[]).flat(Infinity) as Child[]) {
    if (child === null || child === undefined || child === false) continue;
    all.push(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return all;
}
