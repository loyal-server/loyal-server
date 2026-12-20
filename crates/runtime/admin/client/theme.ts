// The colors and logo of this instance: the dashboard, the server's sign-in pages
// and app pages that link the theme. Each person still picks light or dark.
import { get } from "./api.ts";
import { change, may, said, tell } from "./change.ts";
import { fill, h, nodes } from "./dom.ts";
import { table } from "./format.ts";
import { problem } from "./passkeys.ts";

const COLORS = [
  ["accent", "Accent"],
  ["onAccent", "Text on accent"],
  ["background", "Background"],
  ["text", "Text"],
  ["panel", "Panel"],
  ["line", "Line"],
  ["card", "Card background"],
  ["cardText", "Card text"],
  ["header", "Header background"],
  ["rowOdd", "Table odd row"],
  ["rowEven", "Table even row"],
] as const;
/// Each size in percent, with its least and most.
const SIZES = [
  ["text", "Text", 75, 150],
  ["padding", "Paddings", 50, 200],
  ["margin", "Margins", 50, 200],
] as const;
type Sizes = Partial<Record<(typeof SIZES)[number][0], number>>;
type Name = (typeof COLORS)[number][0];
type Mode = "light" | "dark";
type Colors = Partial<Record<Name, string>>;

interface Theme {
  light: Colors;
  dark: Colors;
  sizes?: Sizes;
  logo?: string;
}

interface Found {
  theme: Theme;
  /// Colors that, unless chosen, are another color.
  defaults: Record<Mode, Record<Name, string>> & { follows: Partial<Record<Name, Name>> };
}

/// The problem color, which themes do not change.
const PROBLEM = { light: "#b3261e", dark: "#ff8a80" };
const LOGO_MOST = 200 * 1024;

/// As WCAG counts it, from 1 to 21.
function contrast(one: string, other: string): number {
  const light = (color: string) => {
    const [r, g, b] = [1, 3, 5].map((at) => {
      const part = parseInt(color.slice(at, at + 2), 16) / 255;
      return part <= 0.03928 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
  };
  const [high, low] = [light(one), light(other)].sort((a, b) => b - a);
  return (high! + 0.05) / (low! + 0.05);
}

/// The start of a logo in base64 says its kind.
function source(logo: string): string {
  const kind = logo.startsWith("iVBOR") ? "png" : logo.startsWith("/9j/") ? "jpeg" : "webp";
  return `data:image/${kind};base64,${logo}`;
}

/// Loads what the header and this page take from the theme again.
function apply(logo: boolean): void {
  const now = Date.now();
  document.querySelector<HTMLLinkElement>('link[href^="/_app/theme.css"]')!.href = `/_app/theme.css?${now}`;
  const place = document.querySelector("header .app")!;
  place.querySelector("img")?.remove();
  if (logo) place.prepend(h("img", { class: "logo", src: `/_app/logo?${now}`, alt: "" }));
}

export async function theme(): Promise<Node[]> {
  const found = await get<Found>("/api/theme");
  const canChange = may("admin");
  const status = said();
  /// What is chosen but maybe not saved. A color that is not in it is the default.
  let chosen: Theme = structuredClone(found.theme);

  const color = (mode: Mode, name: Name): string => {
    const followed = found.defaults.follows[name];
    return chosen[mode][name] ?? (followed ? color(mode, followed) : found.defaults[mode][name]);
  };
  const size = (name: (typeof SIZES)[number][0]) => chosen.sizes?.[name] ?? 100;
  const preview = h("div", { class: "previews" });
  const warnings = h("div", {});
  const show = () => {
    const panes = (["light", "dark"] as const).map((mode) => {
      const pane = h(
        "div",
        { class: "preview" },
        h("p", { class: "sample-header" }, h("strong", {}, mode === "light" ? "Light" : "Dark")),
        h("p", {}, "Some text, and ", h("span", { class: "sample-link" }, "a link"), "."),
        h("p", { class: "sample-panel" }, "Text on a panel."),
        h("p", {}, h("span", { class: "sample-button" }, "A button")),
        h(
          "div",
          { class: "sample-card" },
          h("p", {}, "A card"),
          ["First row", "Second row"].map((row, at) => h("div", { class: at ? "sample-even" : "sample-odd" }, row)),
        ),
      );
      // The page already has the saved text size, so this is what differs.
      pane.style.fontSize = `${size("text") / (found.theme.sizes?.text ?? 100)}em`;
      pane.style.setProperty("--theme-padding", `${size("padding") / 100}`);
      pane.style.setProperty("--theme-margin", `${size("margin") / 100}`);
      for (const [name] of COLORS) pane.style.setProperty(`--sample-${name}`, color(mode, name));
      return pane;
    });
    fill(preview, panes);
    const rows = (["light", "dark"] as const).flatMap((mode) =>
      (
        [
          ["Text on background", color(mode, "text"), color(mode, "background")],
          ["Text on panel", color(mode, "text"), color(mode, "panel")],
          ["Text on accent", color(mode, "onAccent"), color(mode, "accent")],
          ["Text on header", color(mode, "text"), color(mode, "header")],
          ["Card text on card", color(mode, "cardText"), color(mode, "card")],
          ["Card text on odd row", color(mode, "cardText"), color(mode, "rowOdd")],
          ["Card text on even row", color(mode, "cardText"), color(mode, "rowEven")],
          ["Links on background", color(mode, "accent"), color(mode, "background")],
          ["Problems on background", PROBLEM[mode], color(mode, "background")],
          ["Problems on card", PROBLEM[mode], color(mode, "card")],
        ] as const
      ).map(([what, front, back]) => {
        const ratio = contrast(front, back);
        return h(
          "tr",
          { class: ratio < 4.5 ? "bad" : null },
          h("th", { scope: "row" }, `${what}, ${mode}`),
          h("td", {}, `${ratio.toFixed(1)} : 1`),
          h("td", {}, ratio < 4.5 ? "Hard to read. Aim for 4.5 : 1 or more" : "Fine"),
        );
      }),
    );
    fill(warnings, table("Contrast", ["Pair", "Ratio", "Verdict"], rows));
  };

  const fields = h("div", { class: "filter-forms" });
  const sizes = h("fieldset", { class: "colors" });
  const logoPlace = h("div", {});
  const draw = () => {
    fill(
      fields,
      (["light", "dark"] as const).map((mode) =>
        h(
          "fieldset",
          { class: "colors" },
          h("legend", {}, mode === "light" ? "Light colors" : "Dark colors"),
          COLORS.map(([name, label]) => {
            const id = `color-${mode}-${name}`;
            const input = h("input", { id, type: "color", value: color(mode, name), disabled: !canChange });
            const note = h("small", {}, chosen[mode][name] ? "chosen" : "default");
            const reset = h("button", { type: "button", class: "small", "aria-label": `Default ${label}, ${mode}` }, "Default");
            reset.disabled = !chosen[mode][name];
            input.addEventListener("input", () => {
              chosen[mode][name] = input.value;
              note.textContent = "chosen";
              reset.disabled = false;
              follow();
              show();
            });
            reset.addEventListener("click", () => {
              delete chosen[mode][name];
              input.value = color(mode, name);
              note.textContent = "default";
              reset.disabled = true;
              input.focus();
              follow();
              show();
            });
            return h("p", { class: "color" }, input, h("label", { for: id }, label), note, canChange ? reset : null);
          }),
        ),
      ),
    );
    drawSizes();
    drawLogo();
    show();
  };

  /// The inputs of colors that are not chosen show what they follow.
  const follow = () => {
    for (const mode of ["light", "dark"] as const)
      for (const [name] of COLORS)
        if (!chosen[mode][name]) fields.querySelector<HTMLInputElement>(`#color-${mode}-${name}`)!.value = color(mode, name);
  };

  const drawSizes = () => {
    fill(
      sizes,
      h("legend", { class: "hidden" }, "Sizes"),
      SIZES.map(([name, label, least, most]) => {
        const id = `size-${name}`;
        const input = h("input", { id, type: "range", min: least, max: most, step: 5, value: size(name), disabled: !canChange });
        const note = h("output", { for: id }, `${size(name)}%`);
        const reset = h("button", { type: "button", class: "small", "aria-label": `Default size, ${label}` }, "Default");
        reset.disabled = !chosen.sizes?.[name];
        input.addEventListener("input", () => {
          (chosen.sizes ??= {})[name] = Number(input.value);
          note.textContent = `${input.value}%`;
          reset.disabled = false;
          show();
        });
        reset.addEventListener("click", () => {
          delete chosen.sizes?.[name];
          input.value = "100";
          note.textContent = "100%";
          reset.disabled = true;
          input.focus();
          show();
        });
        return h("p", { class: "size" }, h("label", { for: id }, label), input, note, canChange ? reset : null);
      }),
    );
  };

  const drawLogo = () => {
    const file = h("input", { id: "logo", type: "file", accept: "image/png,image/jpeg,image/webp" });
    file.addEventListener("change", () => {
      const picked = file.files?.[0];
      if (!picked) return;
      if (picked.size > LOGO_MOST) {
        tell(status, "The logo can have at most 200 kB", true);
        return;
      }
      const reader = new FileReader();
      reader.addEventListener("load", () => {
        chosen.logo = String(reader.result).split(",")[1];
        tell(status, "The logo is not saved yet");
        drawLogo();
        document.querySelector<HTMLElement>("#logo")?.focus();
      });
      reader.readAsDataURL(picked);
    });
    const remove = h("button", { type: "button" }, "Remove the logo");
    remove.addEventListener("click", () => {
      delete chosen.logo;
      tell(status, "Save to remove the logo");
      drawLogo();
      document.querySelector<HTMLElement>("#logo")?.focus();
    });
    fill(
      logoPlace,
      chosen.logo ? h("p", {}, h("img", { class: "logo-preview", src: source(chosen.logo), alt: "The logo" })) : h("p", {}, "No logo."),
      canChange
        ? h("p", { class: "copy-row" }, h("label", { for: "logo" }, "PNG, JPEG or WebP, at most 200 kB"), file, chosen.logo ? remove : null)
        : null,
    );
  };

  const save = async (path: string, body: Record<string, unknown>, what: string) => {
    try {
      const done = await change<{ done: string }>(path, body, what);
      if (!done) return;
      tell(status, done.done);
      Object.assign(found, await get<Found>("/api/theme"));
      chosen = structuredClone(found.theme);
      apply(!!chosen.logo);
      draw();
      exported();
    } catch (error) {
      tell(status, problem(error), true);
    }
  };

  // Two steps: a file from here, chosen there.
  const exportPlace = h("p", {});
  const exported = () => {
    const file = URL.createObjectURL(new Blob([JSON.stringify(found.theme, null, 2)], { type: "application/json" }));
    fill(exportPlace, h("a", { href: file, download: "theme.json" }, "Download the saved theme"));
  };

  const importPart = () => {
    const file = h("input", { id: "theme-file", type: "file", accept: "application/json,.json" });
    file.addEventListener("change", async () => {
      const picked = file.files?.[0];
      if (!picked) return;
      let values: unknown;
      try {
        values = JSON.parse(await picked.text());
      } catch {
        tell(status, `${picked.name} is not a theme file`, true);
        return;
      } finally {
        // So that the same file can be chosen again.
        file.value = "";
      }
      await save("/api/theme/set", { theme: values }, `Replace the theme with the one in ${picked.name}`);
    });
    return h("p", { class: "copy-row" }, h("label", { for: "theme-file" }, "Choose theme.json"), file);
  };

  const saveButton = h("button", { type: "button", class: "primary" }, "Save the theme");
  saveButton.addEventListener("click", () => save("/api/theme/set", { theme: chosen }, "Change the theme"));
  const resetButton = h("button", { type: "button" }, "Reset everything");
  resetButton.addEventListener("click", () => save("/api/theme/reset", {}, "Give the theme its defaults, and remove the logo"));

  draw();
  exported();
  return nodes(
    status,
    h("p", { class: "hint" }, "Used by this dashboard, the sign-in pages, and app pages that link the theme."),
    h("h2", {}, "Colors"),
    fields,
    h("h2", {}, "Sizes"),
    sizes,
    h("h2", {}, "Preview"),
    preview,
    warnings,
    h("h2", {}, "Logo"),
    logoPlace,
    canChange ? h("p", {}, saveButton, " ", resetButton) : null,
    h("h2", {}, "Copy this theme to another environment"),
    h("p", { class: "hint" }, "Each environment, such as staging and production, has a theme of its own."),
    h("h3", {}, "1. On the dashboard that has the theme"),
    exportPlace,
    h("h3", {}, "2. On the other dashboard"),
    canChange ? importPart() : h("p", {}, "An admin chooses the file there. It replaces the whole theme."),
  );
}
