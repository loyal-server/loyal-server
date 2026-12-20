import { render } from "preact";
import { useState } from "preact/hooks";
import { call, CallError } from "loyal-server/client";

function App() {
  const [status, setStatus] = useState("");

  async function greet(form: HTMLFormElement) {
    const name = String(new FormData(form).get("name"));
    try {
      const { text } = await call("greet", { name });
      setStatus(text);
    } catch (error) {
      if (!(error instanceof CallError)) throw error;
      setStatus(error.message);
    }
  }

  return (
    <main>
      <h1>my-app</h1>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          greet(event.currentTarget);
        }}
      >
        <label>
          Your name <input name="name" autocomplete="given-name" />
        </label>
        <button>Greet</button>
      </form>
      <p role="status">{status}</p>
    </main>
  );
}

render(<App />, document.body);
