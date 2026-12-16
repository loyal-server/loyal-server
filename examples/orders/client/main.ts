import { prices } from "../lib/prices";
import styles from "./prices.module.css";

const list = document.querySelector("#prices")!;
for (const [sku, price] of Object.entries(prices)) {
  const item = document.createElement("li");
  item.className = styles.price;
  item.textContent = `${sku}: ${(price / 100).toFixed(2)}`;
  list.append(item);
}
