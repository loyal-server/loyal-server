import { call, CallError } from "script-server/client";
import styles from "./prices.module.css";

const list = document.querySelector("#prices")!;
const form = document.querySelector("form")!;
const status = document.querySelector("[role=status]")!;
const inEuros = (cents: number) => (cents / 100).toFixed(2);

for (const [sku, price] of Object.entries(await call("prices.list"))) {
  const item = document.createElement("li");
  item.className = styles.price!;
  item.textContent = `${sku}: ${inEuros(price)}`;
  list.append(item);
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const data = new FormData(form);
  try {
    const order = { sku: String(data.get("sku")), quantity: Number(data.get("quantity")) };
    const { total } = await call("orders.create", order);
    status.textContent = `Total: ${inEuros(total)}`;
  } catch (error) {
    if (!(error instanceof CallError)) throw error;
    const problems = error.problems.map(({ path, message }) => `${path} ${message}`);
    status.textContent = [error.message, ...problems].join(". ");
  }
});
