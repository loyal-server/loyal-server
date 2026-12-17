// Written by script-server. Changes are lost.
// For front ends with a build of their own, such as Vue or Svelte:
//   import { call } from "../.script-server/call.js";

/// <reference path="./script-server.d.ts" />
/// <reference path="./endpoints.d.ts" />
export { call, CallError, env, getUser, signIn, signOut } from "script-server/client";
