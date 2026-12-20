import { call, CallError, getTheme, getUser, setTheme, signIn, signOut } from "loyal-server/client";
import styles from "./prices.module.css";

const list = document.querySelector("#prices")!;
const form = document.querySelector("form")!;
const status = document.querySelector("[role=status]")!;
const inEuros = (cents: number) => (cents / 100).toFixed(2);

const appearance = document.querySelector<HTMLSelectElement>("#appearance")!;
appearance.value = getTheme();
appearance.addEventListener("change", () => setTheme(appearance.value as ReturnType<typeof getTheme>));

for (const [sku, price] of Object.entries(await call("prices.list"))) {
  const item = document.createElement("li");
  item.className = styles.price!;
  item.textContent = `${sku}: ${inEuros(price)}`;
  list.append(item);
}

const user = await getUser();
const show = (id: string) => (document.querySelector<HTMLElement>(id)!.hidden = false);
const showOrders = async () => {
  const items = (await call("orders.list")).map(({ sku, quantity, total }) => {
    const item = document.createElement("li");
    item.textContent = `${quantity} × ${sku}: ${inEuros(total)}`;
    return item;
  });
  document.querySelector("#orders")!.replaceChildren(...items);
};
if (user) {
  document.querySelector("#email")!.textContent = user.email;
  show("#account");
  show("form");
  await showOrders();
} else {
  show("#visitor");
}
document.querySelector("#sign-in")!.addEventListener("click", signIn);
document.querySelector("#sign-out")!.addEventListener("click", async () => {
  await signOut();
  location.reload();
});

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const data = new FormData(form);
  try {
    const order = { sku: String(data.get("sku")), quantity: Number(data.get("quantity")) };
    const { total } = await call("orders.create", order);
    status.textContent = `Total: ${inEuros(total)}`;
    await showOrders();
  } catch (error) {
    if (!(error instanceof CallError)) throw error;
    const problems = error.problems.map(({ path, message }) => `${path} ${message}`);
    status.textContent = [error.message, ...problems].join(". ");
  }
});
