// Lists every object and function an endpoint can reach, starting from the
// globals, the handler context, import.meta, thrown errors and call sites.
const kinds = [async () => {}, function* () {}, async function* () {}, function () {}];
const own = new Set(kinds);

function walk(roots) {
  const seen = new Map();
  const queue = Object.entries(roots);
  while (queue.length) {
    const [path, value] = queue.shift();
    if (value === null || (typeof value !== "object" && typeof value !== "function")) continue;
    if (seen.has(value) || own.has(value)) continue;
    let native = null;
    if (typeof value === "function") {
      native = /\{\s*\[native code\]\s*\}$/.test(Function.prototype.toString.call(value));
    }
    seen.set(value, { path, type: typeof value, native });
    const proto = Object.getPrototypeOf(value);
    queue.push([`${path}.__proto__`, proto]);
    for (const key of Reflect.ownKeys(value)) {
      const descriptor = Reflect.getOwnPropertyDescriptor(value, key);
      const step = typeof key === "symbol" ? `[${String(key)}]` : `.${key}`;
      if ("value" in descriptor) queue.push([path + step, descriptor.value]);
      else queue.push([`${path}${step}<get>`, descriptor.get], [`${path}${step}<set>`, descriptor.set]);
    }
  }
  return [...seen.values()];
}

const endpoint = {
  async handler(context = {}) {
    own.add(walk).add(this).add(this.handler);
    const errors = [];
    for (const fail of [() => null.x, () => { (function f() { f(); })(); }, () => new Array(-1), () => context.log({ toString: null, valueOf: null })]) {
      try { fail(); } catch (error) { errors.push(error); }
    }
    try { await import("node:fs"); } catch (error) { errors.push(error); }
    const sites = [];
    Error.prepareStackTrace = (_, callsites) => { sites.push(...callsites); return ""; };
    void new Error("sites").stack;
    const nested = context.sleep?.call?.(undefined, 0);
    await nested;
    delete Error.prepareStackTrace;
    const called = [];
    for (const site of sites) {
      for (const name of ["getThis", "getFunction", "getEvalOrigin", "getTypeName", "getFunctionName"]) {
        try { called.push(site[name]?.()); } catch {}
      }
    }
    return walk({
      globalThis, context, "import.meta": import.meta, errors, sites, called, nested,
      syntax: [...kinds.map(Object.getPrototypeOf), [].values(), new Map().entries(), new Set().values(), "".matchAll(/a/g), ""[Symbol.iterator](), /a/, (function () { return arguments; })()],
    });
  },
};
export default { config: {}, endpoints: [["walk.js", endpoint]] };
