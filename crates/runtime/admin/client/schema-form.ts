// Forms from JSON Schema: strings, numbers, booleans, choices, lists and objects.
// Anything else gets `null`, and the JSON editor instead.
import { h } from "./dom.ts";

export type Schema = {
  type?: string | string[];
  description?: string;
  title?: string;
  enum?: unknown[];
  default?: unknown;
  minimum?: number;
  maximum?: number;
  minLength?: number;
  maxLength?: number;
  pattern?: string;
  format?: string;
  items?: Schema;
  minItems?: number;
  maxItems?: number;
  properties?: Record<string, Schema>;
  required?: string[];
  [other: string]: unknown;
};

/// A part of the form. `undefined` leaves an optional field out.
export interface Field {
  node: Node;
  value(): unknown;
}

/// Keywords that the form shows, or that only check.
const KNOWN = new Set([
  "type", "description", "title", "enum", "default", "minimum", "maximum", "minLength", "maxLength",
  "pattern", "format", "items", "minItems", "maxItems", "properties", "required", "additionalProperties",
  "exclusiveMinimum", "exclusiveMaximum", "multipleOf", "uniqueItems", "examples",
]);

/// Whether the form can show every part of `schema`.
export function fits(schema: Schema): boolean {
  if (Object.keys(schema).some((key) => !KNOWN.has(key))) return false;
  if (schema.enum) return schema.enum.every((one) => ["string", "number", "boolean"].includes(typeof one));
  switch (schema.type) {
    case "string":
    case "number":
    case "integer":
    case "boolean":
      return true;
    case "array":
      return !!schema.items && fits(schema.items);
    case "object":
      return Object.values(schema.properties ?? {}).every(fits);
    default:
      return false;
  }
}

let made = 0;

function hint(schema: Schema, id: string): Node | null {
  const parts: string[] = [];
  // Integers without a limit get the largest that JSON numbers hold exactly.
  const maximum = schema.maximum !== undefined && schema.maximum < Number.MAX_SAFE_INTEGER ? schema.maximum : undefined;
  if (schema.description) parts.push(schema.description.replace(/\.$/, ""));
  if (schema.minimum !== undefined && maximum !== undefined) parts.push(`${schema.minimum} to ${maximum}`);
  else if (schema.minimum !== undefined) parts.push(`At least ${schema.minimum}`);
  else if (maximum !== undefined) parts.push(`At most ${maximum}`);
  if (schema.maxLength !== undefined) parts.push(`Up to ${schema.maxLength} characters`);
  if (schema.format) parts.push(`Format: ${schema.format}`);
  return parts.length ? h("small", { id: `${id}-hint`, class: "hint" }, `${parts.join(". ")}.`) : null;
}

/// `label` names the field. `start` is the value to show first, instead of the default.
export function field(schema: Schema, label: string, isRequired: boolean, start?: unknown): Field {
  const id = `field-${++made}`;
  const initial = start !== undefined ? start : schema.default;
  const about = hint(schema, id);
  const described = about ? `${id}-hint` : null;
  const name = isRequired ? label : `${label} (optional)`;

  if (schema.enum) {
    const choices = schema.enum;
    const select = h(
      "select",
      { id, "aria-describedby": described },
      !isRequired && h("option", { value: "" }, "(none)"),
      choices.map((choice, index) => h("option", { value: String(index), selected: choice === initial }, String(choice))),
    );
    return {
      node: h("p", { class: "field" }, h("label", { for: id }, name), select, about),
      value: () => (select.value === "" ? undefined : choices[Number(select.value)]),
    };
  }
  switch (schema.type) {
    case "boolean": {
      const box = h("input", { id, type: "checkbox", checked: initial === true, "aria-describedby": described });
      return {
        node: h("p", { class: "field check" }, box, h("label", { for: id }, name), about),
        value: () => box.checked,
      };
    }
    case "number":
    case "integer": {
      const input = h("input", {
        id,
        type: "number",
        inputmode: schema.type === "integer" ? "numeric" : "decimal",
        step: schema.type === "integer" ? 1 : "any",
        min: schema.minimum,
        max: schema.maximum,
        required: isRequired,
        value: typeof initial === "number" ? initial : null,
        "aria-describedby": described,
      });
      return {
        node: h("p", { class: "field" }, h("label", { for: id }, name), input, about),
        value: () => (input.value === "" ? (isRequired ? null : undefined) : Number(input.value)),
      };
    }
    case "string": {
      const long = (schema.maxLength ?? Infinity) > 200;
      const props = {
        id,
        required: isRequired,
        maxlength: schema.maxLength,
        minlength: schema.minLength,
        spellcheck: "false",
        "aria-describedby": described,
      };
      const input = long ? h("textarea", { ...props, rows: 3 }) : h("input", { ...props, pattern: schema.pattern });
      input.value = typeof initial === "string" ? initial : "";
      return {
        node: h("p", { class: "field" }, h("label", { for: id }, name), input, about),
        value: () => (input.value === "" && !isRequired ? undefined : input.value),
      };
    }
    case "array":
      return list(schema, name, Array.isArray(initial) ? initial : [], about, described);
    default:
      return object(schema, name, typeof initial === "object" && initial !== null ? (initial as Record<string, unknown>) : {}, about, described);
  }
}

function list(schema: Schema, name: string, initial: unknown[], about: Node | null, described: string | null): Field {
  const items = schema.items!;
  const rows = h("ol", { class: "items" });
  const all: Field[] = [];
  const add = (start?: unknown) => {
    const item = field(items, `Item`, true, start);
    all.push(item);
    const remove = h("button", { type: "button" }, "Remove");
    const row = h("li", {}, item.node, remove);
    remove.addEventListener("click", () => {
      all.splice(all.indexOf(item), 1);
      row.remove();
      more.focus();
    });
    rows.append(row);
  };
  const more = h("button", { type: "button" }, "Add an item");
  more.addEventListener("click", () => {
    add();
    rows.lastElementChild?.querySelector<HTMLElement>("input, select, textarea, button")?.focus();
  });
  initial.forEach((one) => add(one));
  return {
    node: h("fieldset", { "aria-describedby": described }, h("legend", {}, name), about, rows, h("p", {}, more)),
    value: () => all.map((item) => item.value() ?? null),
  };
}

function object(schema: Schema, name: string, initial: Record<string, unknown>, about: Node | null, described: string | null): Field {
  const required = new Set(schema.required ?? []);
  const fields = Object.entries(schema.properties ?? {}).map(
    ([key, property]) => [key, field(property, property.title ?? key, required.has(key), initial[key])] as const,
  );
  return {
    node: h("fieldset", { "aria-describedby": described }, h("legend", {}, name), about, fields.map(([, one]) => one.node)),
    value: () => {
      const value: Record<string, unknown> = {};
      for (const [key, one] of fields) {
        const found = one.value();
        if (found !== undefined) value[key] = found;
      }
      return value;
    },
  };
}
