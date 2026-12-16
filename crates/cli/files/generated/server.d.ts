// Written by script-server. Changes are lost.
// Endpoints and tests have the JavaScript language and this, but nothing of
// browsers or Node.

declare const console: Record<"debug" | "error" | "info" | "log" | "warn", (...values: unknown[]) => void>;
declare function queueMicrotask(callback: () => void): void;
