// Added to every page by `script-server dev`. Never part of a finished app.
(() => {
  const version = document.currentScript.dataset.version;
  let events, panel;

  const show = (problem) => {
    panel?.remove();
    panel = undefined;
    if (!problem) return;
    panel = document.createElement("div");
    // Out of reach for the app's own styles.
    const root = panel.attachShadow({ mode: "closed" });
    root.innerHTML = `
      <style>
        section {
          position: fixed; inset: 0; z-index: 2147483647; overflow: auto;
          padding: 2rem; background: #1c1b22; color: #f4f2f7;
          font: 15px/1.5 ui-monospace, monospace;
        }
        h1 { margin: 0 0 1rem; color: #ff8a80; font: 600 18px system-ui, sans-serif; }
        pre { margin: 0 0 1rem; white-space: pre-wrap; overflow-wrap: anywhere; font: inherit; }
        p { margin: 0; color: #b7b2c3; font: 14px system-ui, sans-serif; }
        button { float: right; font: inherit; padding: .25rem .75rem; cursor: pointer; }
      </style>
      <section role="alert">
        <button>Hide</button><h1>This does not build</h1><pre></pre><p></p>
      </section>`;
    // As text, since it contains parts of the code.
    root.querySelector("pre").textContent = problem;
    root.querySelector("p").textContent = version
      ? "The last version that worked is still running. This page updates when you save."
      : "This page updates when you save.";
    root.querySelector("button").onclick = () => show();
    document.documentElement.append(panel);
  };

  const connect = () => {
    events = new EventSource("/_app/_dev/events");
    events.onmessage = ({ data }) => {
      const now = JSON.parse(data);
      // Also after `dev` was restarted, if the app changed meanwhile.
      if (now.version && now.version !== version) location.reload();
      else show(now.problem);
    };
  };
  // Browsers allow six connections to one address. Hidden tabs must not use
  // them all up.
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) events?.close();
    else connect();
  });
  if (!document.hidden) connect();
})();
