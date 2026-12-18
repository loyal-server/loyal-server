// Written by loyal-server. Changes are lost.
// For front ends with a build of their own, such as Vue or Svelte:
//   import { call } from "../.loyal-server/call.js";

/// <reference path="./loyal-server.d.ts" />
/// <reference path="./endpoints.d.ts" />
export { call, CallError, env, getUser, signIn, signOut } from "loyal-server/client";
