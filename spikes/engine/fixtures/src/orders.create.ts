import { defineEndpoint } from "./define.ts";

type Input = { sku: string; quantity: number; delay?: number };
type Output = { orderId: string; sku: string; total: number };

const prices: Record<string, number> = { A1: 250, B2: 1200 };

export default defineEndpoint<Input, Output>({
  name: "orders.create",
  async handler({ input, log, sleep }) {
    const price = prices[input.sku];
    if (price === undefined) throw new RangeError(`unknown sku ${input.sku}`);
    if (input.delay) await sleep(input.delay);
    log(`ordered ${input.quantity} x ${input.sku}`);
    return { orderId: `${input.sku}-${input.quantity}`, sku: input.sku, total: price * input.quantity };
  },
});
