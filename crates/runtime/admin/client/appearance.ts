// Light or dark, for this person in this browser. /_app/theme.js reads it
// before the page is drawn.
import { h } from "./dom.ts";

const KEY = "loyal-server-theme";

export function appearance(): Node {
  const current = document.documentElement.dataset.theme ?? "system";
  const select = h(
    "select",
    { id: "appearance" },
    [["system", "System"], ["light", "Light"], ["dark", "Dark"]].map(([value, label]) =>
      h("option", { value: value!, selected: value === current }, label!),
    ),
  );
  select.addEventListener("change", () => {
    const choice = select.value;
    if (choice === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = choice;
    try {
      if (choice === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, choice);
    } catch {
      // A browser that keeps nothing. The choice holds until the page is left.
    }
  });
  return h("p", { class: "appearance" }, h("label", { for: "appearance" }, "Appearance "), select);
}
