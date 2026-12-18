// What tests import from "script-server/test".

export const tests = [];
let file = "";
export const inFile = (name) => {
  file = name;
};

export const test = (name, run) => {
  if (typeof name !== "string" || typeof run !== "function") {
    throw new TypeError("use test(name, function)");
  }
  const handler = async ({ request, db }) => {
    const callAs = (user) => {
      const call = async (endpoint, input) => {
        if (typeof endpoint !== "string") throw new TypeError("use app.call(name, input)");
        const { problem, ...result } = await request({ call: { name: endpoint, input, user } });
        if (problem) throw fail(problem, call);
        return result;
      };
      return call;
    };
    const as = (role, name) => {
      if (typeof role !== "string") throw new TypeError('use app.as("role") or app.as("role", "name")');
      return { call: callAs({ role, name }) };
    };
    const withToken = (role, scopes, name) => {
      if (typeof role !== "string" || !Array.isArray(scopes)) {
        throw new TypeError('use app.withToken("role", ["orders:read"]) or add a name');
      }
      return { call: callAs({ role, name, scopes }) };
    };
    const agentFor = (role, options) => {
      const { scopes, name, ...other } = options ?? {};
      if (typeof role !== "string" || !Array.isArray(scopes) || Object.keys(other).length > 0) {
        throw new TypeError('use app.agentFor("role", { scopes: ["orders:read"] }), with a name if you like');
      }
      const call = async (tool, input) => {
        if (typeof tool !== "string") throw new TypeError("use agent.call(name, input)");
        const user = { role, name, scopes, agent: true };
        const { problem, output, error } = await request({ call: { name: tool, input, user } });
        if (problem) throw fail(problem, call);
        if (error) throw fail(error.message, call);
        return output;
      };
      return { call };
    };
    const set = async (values) => {
      if (!isObject(values)) throw new TypeError("use app.set({ name: value })");
      const { problem } = await request({ set: values });
      if (problem) throw fail(problem, set);
    };
    const fetches = answerFetches(request);
    let failure;
    try {
      await run({ app: { call: callAs(), as, withToken, agentFor, set, onFetch: fetches.on }, db });
    } catch (error) {
      failure = { error };
    }
    // Comes first, since it is probably why the rest went wrong.
    failure = fetches.failure() ?? failure;
    if (failure) throw failure.error;
  };
  tests.push([file, { name, handler }]);
};

/// Runs the test's own function for everything that the app fetches.
const answerFetches = (request) => {
  let current;
  let failure;
  const toAnswer = (given) => {
    const { status = 200, headers = {}, body = "", json, ...other } = given;
    const unknown = Object.keys(other);
    if (unknown.length > 0) throw new TypeError(`an answer has no "${unknown[0]}"`);
    if (json !== undefined) {
      const type = { "content-type": "application/json" };
      return { status, headers: { ...type, ...headers }, body: JSON.stringify(json) };
    }
    return { status, headers, body: typeof body === "string" ? body : { base64: body.toBase64() } };
  };
  const answer = async ({ id, question }) => {
    let reply;
    try {
      const { body } = question;
      const given = await current({ ...question, body: typeof body === "string" ? body : body.base64 });
      const error = `the test has no answer for ${question.method} ${question.url}`;
      reply = given === undefined ? { error } : { answer: toAnswer(given) };
    } catch (error) {
      failure ??= { error };
      reply = { error: "the test failed while it answered" };
    }
    const { problem } = (await request({ answerFetch: { id, ...reply } })) ?? {};
    if (problem) {
      failure ??= { error: new TypeError(`the answer to ${question.url} is not valid: ${problem}`) };
      await request({ answerFetch: { id, error: "the answer of the test is not valid" } });
    }
  };
  const listen = async () => {
    for (;;) {
      const asked = await request("nextFetch");
      if (asked === null) return;
      void answer(asked);
    }
  };
  return {
    on(run) {
      if (typeof run !== "function") throw new TypeError("use app.onFetch(function)");
      const isFirst = current === undefined;
      current = run;
      if (isFirst) void listen();
    },
    failure: () => failure,
  };
};

/// Leaves this file out of the stack, so that it starts in the test.
const fail = (message, from) => {
  const error = new Error(message);
  Error.captureStackTrace?.(error, from);
  return error;
};

const show = (value) => {
  if (value instanceof Error) return String(value);
  if (typeof value === "bigint") return `${value}n`;
  if (value instanceof Map || value instanceof Set) {
    return `${value.constructor.name} ${show([...value])}`;
  }
  if (typeof value === "number" || typeof value === "function") return String(value);
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
};

const isObject = (value) => typeof value === "object" && value !== null;

const isEqual = (a, b, isPartial, seen = new Map()) => {
  if (Object.is(a, b)) return true;
  if (!isObject(a) || !isObject(b)) return false;
  if (Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
  // The same pair again means that both are circular in the same way.
  if (seen.get(a) === b) return true;
  seen.set(a, b);
  if (a instanceof Date) return Object.is(a.getTime(), b.getTime());
  if (a instanceof RegExp) return String(a) === String(b);
  if (a instanceof Error && (a.name !== b.name || a.message !== b.message)) return false;
  if (a instanceof Map || a instanceof Set) {
    return isEqual([...a], [...b], false, seen);
  }
  if (Array.isArray(a) && a.length !== b.length) return false;
  // A missing property and one that is undefined mean the same in JSON.
  const keys = (value) => Object.keys(value).filter((key) => value[key] !== undefined);
  const expected = keys(b);
  if (!isPartial && keys(a).length !== expected.length) return false;
  return expected.every((key) => Object.hasOwn(a, key) && isEqual(a[key], b[key], isPartial, seen));
};

const matchers = (actual, isNot) => {
  const check = (passes, text, expected, from) => {
    if (passes === isNot) {
      throw fail(`expected ${show(actual)} ${isNot ? "not " : ""}${text} ${show(expected)}`, from);
    }
  };
  return {
    toBe(expected) {
      check(Object.is(actual, expected), "to be", expected, this.toBe);
    },
    toEqual(expected) {
      check(isEqual(actual, expected, false), "to equal", expected, this.toEqual);
    },
    toMatchObject(expected) {
      check(isEqual(actual, expected, true), "to match", expected, this.toMatchObject);
    },
    toContain(expected) {
      const contains = typeof actual?.includes === "function" && actual.includes(expected);
      check(contains, "to contain", expected, this.toContain);
    },
    async toThrow(expected = "") {
      const name = "the function";
      let error;
      let didThrow = false;
      // Made here, since the stack no longer leads to the test after waiting.
      const wrong = fail("", this.toThrow);
      const report = (text) => {
        wrong.message = text;
        throw wrong;
      };
      try {
        await (typeof actual === "function" ? actual() : actual);
      } catch (thrown) {
        error = thrown;
        didThrow = true;
      }
      const message = String(error?.message ?? error);
      const matches = didThrow && message.includes(expected);
      if (matches === isNot) {
        const found = didThrow ? `it threw ${show(message)}` : "it did not throw";
        report(`expected ${name} ${isNot ? "not " : ""}to throw ${show(expected)}, but ${found}`);
      }
    },
  };
};

export const expect = (actual) => {
  const found = matchers(actual, false);
  found.not = matchers(actual, true);
  return found;
};
