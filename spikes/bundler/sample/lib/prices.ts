export enum Product {
  Apple = "A1",
  Bread = "B2",
}

const prices: Record<Product, number> = { [Product.Apple]: 250, [Product.Bread]: 1200 };

export function priceOf(sku: Product): number {
  return prices[sku];
}
