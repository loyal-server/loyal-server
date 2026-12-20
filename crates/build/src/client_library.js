// What front ends import from "loyal-server/client".

/// Why a call gave no result.
export class CallError extends Error {
  name = "CallError";

  constructor({ code, message, status, problems = [], detail, requestId }, options) {
    super(message, options);
    this.code = code;
    this.status = status;
    this.problems = problems;
    this.detail = detail;
    this.requestId = requestId;
  }
}

export const call = async (name, input, { signal } = {}) => {
  const unexpected = (cause, status) =>
    new CallError({ code: "unexpected", message: "The server gave an answer that is not from the app", status }, { cause });
  let response, text;
  try {
    response = await fetch(`/_app/call/${encodeURIComponent(name)}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      // Nothing at all is different from null.
      body: input === undefined ? undefined : JSON.stringify(input),
      signal,
    });
    text = await response.text();
  } catch (cause) {
    // Whoever stopped the call knows why.
    if (signal?.aborted) throw cause;
    throw new CallError({ code: "unreachable", message: "The server cannot be reached", status: 0 }, { cause });
  }
  let answer;
  try {
    answer = JSON.parse(text);
  } catch (cause) {
    // From something in between, such as a proxy.
    throw unexpected(cause, response.status);
  }
  if (response.ok) return answer;
  if (typeof answer?.error?.code !== "string") throw unexpected(undefined, response.status);
  throw new CallError({ ...answer.error, status: response.status });
};

export const getUser = async () => {
  const response = await fetch("/auth/user");
  // An app without users has no such address.
  if (response.status === 404) return null;
  if (!response.ok) throw new CallError({ code: "unexpected", message: "The server cannot say who is signed in", status: response.status });
  return await response.json();
};
export const signIn = () => {
  const { pathname, search, hash } = location;
  location.assign(`/auth/sign-in?next=${encodeURIComponent(pathname + search + hash)}`);
};
export const signOut = async () => {
  const response = await fetch("/auth/sign-out", { method: "POST" });
  if (!response.ok) throw new CallError({ code: "unexpected", message: "Signing out did not work", status: response.status });
};

export const track = (name) => {
  // Kept alive, so that it arrives also when the page is being left.
  fetch("/_app/track", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ name }),
    keepalive: true,
  }).catch(() => {
    // Nothing that the page does depends on it.
  });
};

// /_app/theme.js reads the same key before the page is drawn.
const THEME = "loyal-server-theme";
const isMode = (choice) => choice === "light" || choice === "dark";
export const getTheme = () => {
  // What the page shows, which a link can have chosen for this visit.
  const shown = globalThis.document?.documentElement.dataset.theme;
  if (isMode(shown) || shown === "system") return shown;
  try {
    const choice = localStorage.getItem(THEME);
    if (isMode(choice)) return choice;
  } catch {
    // A browser that keeps nothing.
  }
  return "system";
};
export const setTheme = (choice) => {
  if (isMode(choice)) document.documentElement.dataset.theme = choice;
  else delete document.documentElement.dataset.theme;
  try {
    if (isMode(choice)) localStorage.setItem(THEME, choice);
    else localStorage.removeItem(THEME);
  } catch {
    // The choice holds until the page is left.
  }
};

const read = () => {
  // Not there in workers, or if another server sent the page.
  const element = globalThis.document?.querySelector("script#loyal-server-env");
  return Object.freeze({ __proto__: null, ...JSON.parse(element?.textContent ?? "{}") });
};
/// The environment values that the app declares as public.
export const env = /* @__PURE__ */ read();
