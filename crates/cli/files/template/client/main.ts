const form = document.querySelector("form")!;
const status = document.querySelector("[role=status]")!;

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const name = new FormData(form).get("name");
  const response = await fetch("/api/greet", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ name }),
  });
  const result = await response.json();
  status.textContent = response.ok ? result.text : result.error.message;
});
