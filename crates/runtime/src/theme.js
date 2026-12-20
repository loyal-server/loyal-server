// Sets what this person chose before the page is drawn, so load it in <head>
// without "defer". Without a choice, the system decides.
try {
  const choice = localStorage.getItem("loyal-server-theme");
  if (choice === "light" || choice === "dark") document.documentElement.dataset.theme = choice;
} catch {
  // A browser that keeps nothing.
}
