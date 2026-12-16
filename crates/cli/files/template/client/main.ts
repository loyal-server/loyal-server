import { call, CallError } from "script-server/client";

const form = document.querySelector("form")!;
const status = document.querySelector("[role=status]")!;

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const name = String(new FormData(form).get("name"));
  try {
    const { text } = await call("greet", { name });
    status.textContent = text;
  } catch (error) {
    if (!(error instanceof CallError)) throw error;
    status.textContent = error.message;
  }
});
