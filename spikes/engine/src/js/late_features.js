// V8 adds some globals and features when a runtime starts from a snapshot,
// after app code has run. It replaces a global of the same name, and crashes if
// the app already has a property there or has frozen the object. So the app's
// own versions are set aside before the snapshot is made. At startup, Rust
// deletes every global that is not on the allowlist, and then they are put back.
//
// Runs before app code and takes what it needs, because app code may replace
// any built-in function before `setAside` and `putBack` are called.
((allowedGlobals) => {
  "use strict";
  const { getOwnPropertyDescriptor, deleteProperty, defineProperty, isExtensible, ownKeys, setPrototypeOf } = Reflect;
  const allowed = { __proto__: null };
  for (const name of allowedGlobals) allowed[name] = true;

  // A test keeps the names listed here complete.
  const features = [
    [globalThis, "globalThis", ["Temporal"]],
    [Error, "Error", ["stackTraceLimit"]],
    [Iterator, "Iterator", ["concat", "zip", "zipKeyed"]],
    [Iterator.prototype, "Iterator.prototype", ["join", "includes"]],
    [Date.prototype, "Date.prototype", ["toTemporalInstant"]],
  ];
  // A linked list, since app code can watch what is added to an array.
  let last = null;

  // Returns what is wrong, or an empty string.
  const move = (owner, ownerName, name) => {
    const own = getOwnPropertyDescriptor(owner, name);
    if (own === undefined) return "";
    if (!deleteProperty(owner, name)) return `app code must not lock ${ownerName}.${name}`;
    setPrototypeOf(own, null);
    last = { __proto__: null, owner, name, own, previous: last };
    return "";
  };

  const setAside = () => {
    for (let i = 0; i < features.length; i++) {
      const owner = features[i][0], ownerName = features[i][1], names = features[i][2];
      if (!isExtensible(owner)) return `app code must not freeze ${ownerName}`;
      for (let j = 0; j < names.length; j++) {
        const problem = move(owner, ownerName, names[j]);
        if (problem !== "") return problem;
      }
    }
    const names = ownKeys(globalThis);
    for (let i = 0; i < names.length; i++) {
      if (typeof names[i] !== "string" || allowed[names[i]]) continue;
      const problem = move(globalThis, "globalThis", names[i]);
      if (problem !== "") return problem;
    }
    return "";
  };
  const putBack = () => {
    for (; last !== null; last = last.previous) defineProperty(last.owner, last.name, last.own);
    return "";
  };
  return [setAside, putBack];
})
