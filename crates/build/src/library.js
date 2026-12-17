// What endpoints import from "script-server".

export const defineApp = (app) => app;
export const defineSeed = (seed) => seed;
export const defineEndpoint = (endpoint) => {
  // A schema with these only makes sense as a field. Found here, the error names
  // the developer's file.
  for (const field of ["input", "output"]) {
    const given = endpoint?.[field];
    if (given instanceof Schema) inner(given, `"${field}"`, defineEndpoint);
  }
  return endpoint;
};

/// Leaves this file out of the stack, so that it starts in the developer's code.
const wrong = (message, from) => {
  const error = new TypeError(message);
  Error.captureStackTrace?.(error, from);
  return error;
};

/// Holds JSON Schema, and never changes. The runtime checks everything in it, and
/// refuses rules that do not fit the type.
class Schema {
  #json;
  #presence;

  constructor(json, presence = "required") {
    this.#json = json;
    this.#presence = presence;
  }
  static json(schema) {
    return schema.#json;
  }
  static presence(schema) {
    return schema.#presence;
  }
  #with(rules, presence = this.#presence) {
    return new Schema({ ...this.#json, ...rules }, presence);
  }

  min(value) {
    return this.#with({ [bounds(this.#json)[0]]: value });
  }
  max(value) {
    return this.#with({ [bounds(this.#json)[1]]: value });
  }
  pattern(pattern) {
    const isRegExp = pattern instanceof RegExp;
    if (isRegExp && pattern.flags.replace("u", "") !== "") {
      throw wrong("patterns cannot have flags", this.pattern);
    }
    const source = isRegExp ? pattern.source : pattern;
    // Fails if this is not a pattern, or if it could be read in two ways.
    new RegExp(source, "u");
    return this.#with({ pattern: source });
  }
  email() {
    return this.#with({ format: "email" });
  }
  url() {
    // Other schemes, such as `javascript:`, are dangerous in links.
    return this.#with({ format: "uri", pattern: "^https?://" });
  }
  date() {
    return this.#with({ format: "date" });
  }
  dateTime() {
    return this.#with({ format: "date-time" });
  }
  describe(description) {
    return this.#with({ description });
  }
  nullable() {
    return new Schema({ anyOf: [inner(this, "nullable()", this.nullable), { type: "null" }] });
  }
  optional() {
    return this.#with({}, "optional");
  }
  default(value) {
    return this.#with({ default: value }, "default");
  }
  toJSON() {
    return this.#json;
  }
}

/// Where the runtime finds the parts of a query. JSON cannot contain a symbol, so
/// nothing that a user sends is ever taken for one.
const parts = Symbol.for("script-server.sql");

const query = (text, values) =>
  Object.freeze({ [parts]: Object.freeze({ text, values: Object.freeze(values) }) });

const name = (text) => {
  if (typeof text !== "string" || text === "") throw wrong("sql.name needs the name of a column or table", name);
  return query(`"${text.replaceAll('"', '""')}"`, []);
};
const text = (source, values = []) => {
  if (typeof source !== "string" || !Array.isArray(values)) throw wrong("use sql.text(text, values)", text);
  return query(source, [...values]);
};
/// Text becomes part of the query, and values never do. Both are as written, since
/// backslashes mean nothing in SQL.
const template = ({ raw }, ...given) => {
  let sql = raw[0];
  const values = [];
  for (let i = 0; i < given.length; i++) {
    const inner = given[i]?.[parts];
    sql += inner ? inner.text : "?";
    values.push(...(inner ? inner.values : [given[i]]));
    sql += raw[i + 1];
  }
  return query(sql, values);
};
// Functions have a name already, which cannot just be assigned.
export const sql = Object.freeze(
  Object.defineProperties(template, { name: { value: name }, text: { value: text } }),
);

const bounds = ({ type }) => {
  if (type === "string") return ["minLength", "maxLength"];
  if (type === "array") return ["minItems", "maxItems"];
  return ["minimum", "maximum"];
};

const inner = (schema, where, from) => {
  if (!(schema instanceof Schema)) throw wrong(`${where} needs a schema`, from);
  if (Schema.presence(schema) !== "required") {
    throw wrong(`${where} cannot be optional or have a default. Only fields of an object can`, from);
  }
  return Schema.json(schema);
};

export const schema = Object.freeze({
  string: () => new Schema({ type: "string" }),
  number: () => new Schema({ type: "number" }),
  // JavaScript cannot tell larger whole numbers apart.
  int: () =>
    new Schema({ type: "integer", minimum: Number.MIN_SAFE_INTEGER, maximum: Number.MAX_SAFE_INTEGER }),
  boolean: () => new Schema({ type: "boolean" }),
  oneOf: (...values) => new Schema({ type: typeof values[0], enum: values }),
  array: (items) => new Schema({ type: "array", items: inner(items, "array()", schema.array) }),
  record: (values) =>
    new Schema({ type: "object", additionalProperties: inner(values, "record()", schema.record) }),
  object: (fields) => {
    const properties = {};
    const required = [];
    for (const [name, field] of Object.entries(fields)) {
      if (!(field instanceof Schema)) throw wrong(`the field "${name}" needs a schema`, schema.object);
      if (Schema.presence(field) === "required") required.push(name);
      Object.defineProperty(properties, name, { value: Schema.json(field), enumerable: true });
    }
    return new Schema({ type: "object", properties, required, additionalProperties: false });
  },
});
