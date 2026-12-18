// Changes ask first in production, and say what happened.
import { post, type Role, type State } from "./api.ts";
import { h } from "./dom.ts";

let current: State;

export function setState(state: State): void {
  current = state;
}

export function may(role: Role): boolean {
  const order: Role[] = ["viewer", "admin", "owner"];
  return !!current.admin && order.indexOf(current.admin.role) >= order.indexOf(role);
}

/// Whether admins sign in, as on a running server. Not in development.
export function signsIn(): boolean {
  return current.gate.signIn;
}

/// Sends a change, after asking in production. `null` if the admin did not
/// confirm it.
export async function change<T>(path: string, body: Record<string, unknown>, what: string): Promise<T | null> {
  if (current.production) {
    const name = current.environment ?? "an environment without a name, which counts as production";
    if (!confirm(`${what}?\n\nThis is ${name}.`)) return null;
  }
  return post<T>(path, { ...body, confirm: current.production });
}

/// A place that screen readers announce.
export function said(): HTMLElement {
  return h("p", { class: "said", role: "status", "aria-live": "polite" });
}

export function tell(place: HTMLElement, text: string, isProblem = false): void {
  place.className = isProblem ? "said problem" : "said";
  place.setAttribute("role", isProblem ? "alert" : "status");
  place.textContent = text;
}

/// Text to copy, such as a link or a code.
export function copyable(label: string, text: string): Node {
  const id = `copy-${Math.random().toString(36).slice(2)}`;
  const field = h("input", { id, readonly: true, value: text, class: "copy", size: Math.min(text.length + 2, 70) });
  const button = h("button", { type: "button" }, "Copy");
  button.addEventListener("click", async () => {
    field.select();
    await navigator.clipboard?.writeText(text).catch(() => null);
    button.textContent = "Copied";
  });
  return h("p", { class: "copy-row" }, h("label", { for: id }, label), field, button);
}
