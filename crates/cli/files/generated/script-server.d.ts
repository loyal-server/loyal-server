// Written by script-server. Changes are lost.

declare module "script-server" {
  export interface App {
    name: string;
    version: string;
    /** A front end with a build of its own, such as Vue or Svelte. */
    client?: {
      /** Runs in the project's folder. */
      command: string;
      /** The folder it writes to. Everything in it becomes public. */
      output: string;
    };
  }

  export function defineApp(app: App): App;

  /** What a handler can use. */
  export interface Context<Input> {
    /** The request's JSON. It is not checked against this type yet. */
    input: Input;
    log(...values: unknown[]): void;
    /** Time spent waiting counts towards the time limit. */
    sleep(milliseconds: number): Promise<void>;
  }

  export interface Endpoint<Input, Output> {
    /** Unique in the app, such as "orders.create". */
    name: string;
    description?: string;
    /** "POST" if left out. */
    method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
    path: `/${string}`;
    /** Who may call it. Other values come with user accounts. */
    access: "public";
    /** Runs in a fresh copy of the app for every request. Must return JSON. */
    handler(context: Context<Input>): Output | Promise<Output>;
  }

  export function defineEndpoint<Input = unknown, Output = unknown>(
    endpoint: Endpoint<Input, Output>,
  ): Endpoint<Input, Output>;
}

declare module "script-server/test" {
  /** Exactly one of `output` and `error` is there. */
  export interface Result {
    output?: any;
    error?: {
      code: string;
      message: string;
      status: number;
      /** Why a handler failed. Only tests and `dev` see this. */
      detail?: string;
    };
  }

  export interface TestContext {
    app: {
      /** Calls an endpoint by its name, the way a visitor's browser would. */
      call(endpoint: string, input?: unknown): Promise<Result>;
    };
  }

  export function test(name: string, run: (context: TestContext) => void | Promise<void>): void;

  export interface Matchers {
    /** The same value, or the same object. */
    toBe(expected: unknown): void;
    /** The same content. */
    toEqual(expected: unknown): void;
    /** Has at least these properties. */
    toMatchObject(expected: object): void;
    /** For text and arrays. */
    toContain(expected: unknown): void;
    /** Use with `await`. The error's message must contain `text`. */
    toThrow(text?: string): Promise<void>;
  }

  export function expect(actual: unknown): Matchers & { not: Matchers };
}
