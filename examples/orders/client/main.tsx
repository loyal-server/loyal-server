import { render } from "preact";
import { signal } from "@preact/signals";
import { call, CallError, getTheme, getUser, setTheme, signIn, signOut, track } from "loyal-server/client";
import styles from "./prices.module.css";

const inEuros = (cents: number) => (cents / 100).toFixed(2);

const prices = signal<[string, number][]>([]);
/** `undefined` until the server has said who is signed in. */
const user = signal<Awaited<ReturnType<typeof getUser>> | undefined>(undefined);
const orders = signal<{ sku: string; quantity: number; total: number }[]>([]);
const status = signal("");

async function showOrders() {
  orders.value = await call("orders.list");
}

async function order(form: HTMLFormElement) {
  const data = new FormData(form);
  try {
    const wanted = { sku: String(data.get("sku")), quantity: Number(data.get("quantity")) };
    const { total } = await call("orders.create", wanted);
    status.value = `Total: ${inEuros(total)}`;
    await showOrders();
  } catch (error) {
    if (!(error instanceof CallError)) throw error;
    const problems = error.problems.map(({ path, message }) => `${path} ${message}`);
    status.value = [error.message, ...problems].join(". ");
  }
}

function Account() {
  if (user.value === undefined) return null;
  if (!user.value) {
    return (
      <p>
        <button
          type="button"
          id="sign-in"
          onClick={() => {
            track("sign_in_clicked");
            signIn();
          }}
        >
          Sign in to order
        </button>
      </p>
    );
  }
  return (
    <>
      <p>
        <a href="/auth/account">{user.value.email}</a>{" "}
        <button type="button" id="sign-out" onClick={async () => (await signOut(), location.reload())}>
          Sign out
        </button>
      </p>
      <form
        class="card"
        onSubmit={(event) => {
          event.preventDefault();
          order(event.currentTarget);
        }}
      >
        <label>
          Product <input name="sku" required />
        </label>
        <label>
          Quantity <input name="quantity" type="number" defaultValue="1" />
        </label>
        <button>Order</button>
      </form>
    </>
  );
}

function App() {
  return (
    <>
      <header>
        <h1>Orders</h1>
        <label>
          Appearance{" "}
          <select
            id="appearance"
            value={getTheme()}
            onChange={(event) => setTheme(event.currentTarget.value as ReturnType<typeof getTheme>)}
          >
            <option value="system">System</option>
            <option value="light">Light</option>
            <option value="dark">Dark</option>
          </select>
        </label>
      </header>
      <main>
        <ul>
          {prices.value.map(([sku, price]) => (
            <li key={sku} class={styles.price}>
              {sku}: {inEuros(price)}
            </li>
          ))}
        </ul>
        <Account />
        <p role="status">{status}</p>
        {orders.value.length ? (
          <table>
            <caption>Your orders</caption>
            <thead>
              <tr>
                <th scope="col">Product</th>
                <th scope="col">Quantity</th>
                <th scope="col">Total</th>
              </tr>
            </thead>
            <tbody>
              {orders.value.map(({ sku, quantity, total }, at) => (
                <tr key={at}>
                  <td>{sku}</td>
                  <td>{quantity}</td>
                  <td>{inEuros(total)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : null}
      </main>
    </>
  );
}

render(<App />, document.body);

prices.value = Object.entries(await call("prices.list"));
user.value = await getUser();
if (user.value) await showOrders();
