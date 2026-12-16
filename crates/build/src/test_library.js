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
  const handler = async ({ request }) => {
    const call = async (endpoint, input) => {
      const { problem, ...result } = await request({ call: endpoint, input });
      if (problem) throw fail(problem, call);
      return result;
    };
    await run({ app: { call } });
  };
  tests.push([file, { name, handler }]);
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
