/** Prices in cents. Used by both the page and the endpoint. */
export const prices: Record<string, number> = { A1: 250, B2: 1200 };

export function total(sku: string, quantity: number): number | undefined {
  const price = prices[sku];
  return price === undefined ? undefined : price * quantity;
}
