// Measured endpoints. Each request is { route, body }.
const READ = "SELECT id, sku, quantity FROM orders WHERE id = ?";
let seen = 0;

const routes = {
  constant: () => ({ ok: true }),
  validate({ body }) {
    const { sku, quantity, note } = body ?? {};
    if (typeof sku !== "string" || !/^[A-Z]\d{1,6}$/.test(sku)) throw new TypeError("bad sku");
    if (!Number.isInteger(quantity) || quantity < 1 || quantity > 100) throw new TypeError("bad quantity");
    if (note !== undefined && typeof note !== "string") throw new TypeError("bad note");
    return { sku, quantity, note };
  },
  async read1({ body }, db) {
    return (await db.all(READ, body.id))[0];
  },
  async read5({ body }, db) {
    const rows = [];
    for (let i = 0; i < 5; i++) rows.push((await db.all(READ, body.id + i))[0]);
    return rows;
  },
  async wait(_, _db, sleep) {
    await sleep(20);
    return { ok: true };
  },
  // Shows whether module state carries over between requests.
  seen: () => ({ seen: ++seen }),
  loop() { for (;;); },
  random: () => ({ random: Math.random() }),
  // Uses over 2 GB before V8 notices any limit. See spike B.
  balloon: () => new Array(2 ** 27).fill({}).length,
  // Runs native code in the worker. Only exists in builds with the probe feature.
  probe: ({ body }, db) => db.all("probe", body.database),
  // Cannot be interrupted. See spike B.
  hang: () => Array.prototype.includes.call({ length: 2 ** 53 - 1 }, 1),
};

export default {
  handler({ input, db, sleep }) {
    const route = Object.hasOwn(routes, input.route) ? routes[input.route] : null;
    if (!route) throw new Error("no such route");
    return route(input, db, sleep);
  },
};
