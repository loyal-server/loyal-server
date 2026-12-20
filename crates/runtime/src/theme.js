// Sets what this person chose before the page is drawn, so load it in <head>
// without "defer". Without a choice, the system decides. A link can ask for
// ?theme=light, dark or system, for this visit only.
try {
  const isMode = (mode) => mode === "light" || mode === "dark" || mode === "system";
  let choice = new URLSearchParams(location.search).get("theme");
  if (!isMode(choice)) choice = localStorage.getItem("loyal-server-theme");
  if (isMode(choice)) document.documentElement.dataset.theme = choice;
} catch {
  // A browser that keeps nothing.
}
