// What front ends import from "script-server/client".

/// Why a call gave no result.
export class CallError extends Error {
  name = "CallError";

  constructor({ code, message, status, problems = [], detail }, options) {
    super(message, options);
    this.code = code;
    this.status = status;
    this.problems = problems;
    this.detail = detail;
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

const read = () => {
  // Not there in workers, or if another server sent the page.
  const element = globalThis.document?.querySelector("script#script-server-env");
  return Object.freeze({ __proto__: null, ...JSON.parse(element?.textContent ?? "{}") });
};
/// The environment values that the app declares as public.
export const env = /* @__PURE__ */ read();
