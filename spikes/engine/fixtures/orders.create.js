// fixtures/src/define.ts
var defineEndpoint = (endpoint) => endpoint;

// fixtures/src/orders.create.ts
var prices = { A1: 250, B2: 1200 };
var orders_create_default = defineEndpoint({
  name: "orders.create",
  async handler({ input, log, sleep }) {
    const price = prices[input.sku];
    if (price === void 0) throw new RangeError(`unknown sku ${input.sku}`);
    if (input.delay) await sleep(input.delay);
    log(`ordered ${input.quantity} x ${input.sku}`);
    return { orderId: `${input.sku}-${input.quantity}`, sku: input.sku, total: price * input.quantity };
  }
});
export {
  orders_create_default as default
};
