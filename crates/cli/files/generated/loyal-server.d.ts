// Written by loyal-server. Changes are lost.

declare module "loyal-server" {
  export interface App<
    Variables extends Record<string, Variable> = Record<string, Variable>,
    Changeable extends Record<string, WithDefault<any, any>> = Record<string, WithDefault<any, any>>,
    Gates extends Record<string, string> = Record<string, string>,
    Roles extends readonly string[] = readonly string[],
  > {
    name: string;
    version: string;
    /**
     * Where the app's own code is, such as "https://github.com/you/shop". The
     * dashboard links to it.
     */
    repository?: string;
    /** A front end with a build of its own, such as Vue or Svelte. */
    client?: {
      /** Runs in the project's folder. */
      command: string;
      /** The folder it writes to. Everything in it becomes public. */
      output: string;
    };
    /**
     * What users can be, such as `["customer", "staff"]`. Each user has one role, and
     * new ones get the first. Without this, the app has no users.
     */
    roles?: Roles;
    /**
     * How people get and use accounts. Needed with `roles`. The server has the pages
     * for it, such as /auth/sign-in and /auth/account. The file auth.css in the
     * project's folder changes how they look.
     */
    signIn?: {
      /**
       * "open" lets everyone with an email address make an account, which needs a mail
       * server in production. With "invited", whoever runs the app invites them.
       */
      signUp: "open" | "invited";
      /** With an email address and a password. */
      password?: boolean;
      /**
       * Whether users can make API tokens on /auth/account, for programs that act for
       * them. Needs `scopes`. Tokens reach only endpoints with a `scope`.
       */
      tokens?: boolean;
      /**
       * Users add passkeys on /auth/account, and then sign in with their device, such
       * as with a fingerprint. They belong to the host of PUBLIC_URL, which needs HTTPS.
       */
      passkeys?: boolean;
      /**
       * With a Google account. Whoever runs the app sets GOOGLE_CLIENT_ID and
       * GOOGLE_CLIENT_SECRET, and tells Google the address that `check` shows.
       */
      google?: boolean;
      /** With a GitHub account, and GITHUB_CLIENT_ID and GITHUB_CLIENT_SECRET. */
      github?: boolean;
      /**
       * Others with OpenID Connect, by a lowercase name such as "acme". It needs
       * ACME_CLIENT_ID and ACME_CLIENT_SECRET.
       */
      providers?: Record<string, OpenIdProvider>;
    };
    /**
     * What users can allow API tokens and agents to do, by a name such as
     * "orders:read". Endpoints name theirs as `scope`.
     */
    scopes?: Record<`${string}:${string}`, Scope>;
    /** What endpoints can reach with `fetch`. Nothing if left out. */
    fetch?: { allow: (string | AllowedHost)[] };
    /**
     * Values that whoever runs the app sets in its environment, by names such as
     * "PAYMENTS_KEY". The app does not start without them. `dev` and `test` also
     * read them from the file .env.
     */
    env?: Variables;
    /**
     * Values that whoever runs the app can change while it runs, such as
     * `banner: schema.string().max(200).default("")`. Each needs a default. They are
     * not for secrets, which belong in `env`.
     */
    settings?: Changeable;
    /**
     * Parts of the app that can be turned on while it runs, by a name such as
     * "newCheckout", each with a description. They are off at first. They can be on for
     * everyone, for one role, or for a share of users such as 20%.
     */
    features?: Gates;
    /**
     * What the app counts for itself, such as orders or money spent, by a name
     * such as "total_spend". Code records them with `track`.
     */
    metrics?: Record<
      string,
      {
        description: string;
        /** Labels to tell it apart by, at most 2, such as ["sku"]. */
        by?: string[];
        /** "money": whole numbers of the smallest unit, such as cents. */
        unit?: "money";
        /** "page": pages can record it too, without a value or labels. */
        from?: "page";
      }
    >;
    /**
     * Other sites that pages can use, such as "https://cdn.example.com". Browsers
     * refuse everything that is not listed.
     */
    browser?: {
      scripts?: string[];
      styles?: string[];
      images?: string[];
      fonts?: string[];
      media?: string[];
      /** Where scripts can send data. */
      connect?: string[];
      /** Pages that can be shown inside the app's own. */
      frames?: string[];
      /** What pages can ask the user for. */
      features?: (
        | "bluetooth"
        | "camera"
        | "display-capture"
        | "geolocation"
        | "hid"
        | "microphone"
        | "midi"
        | "payment"
        | "serial"
        | "usb"
      )[];
    };
  }

  export type Variable =
    /** Is kept out of the log, and must not be in the code. */
    | { secret: true; public?: false }
    /** The front end can have it too. */
    | { public: true; secret?: false }
    | { secret?: false; public?: false };

  export interface AllowedHost {
    /** One exact host, with its port if that is not 443, such as "localhost:9000". */
    host: string;
    /** It can be on this computer or in a private network, and used with http. */
    private?: boolean;
  }

  export interface OpenIdProvider {
    /** For people, as in "Continue with Acme". At most 40 characters. */
    name: string;
    /** Such as "https://login.acme.example". Its sign-in is found from there. */
    issuer: string;
    /** It can be on this computer or in a private network, and used with http. */
    private?: boolean;
  }

  export interface Scope {
    access: "read" | "write";
    /** Users see this when they make a token, or an agent asks for access. */
    description: string;
  }

  export function defineApp<
    const Variables extends Record<string, Variable> = {},
    const Changeable extends Record<string, WithDefault<any, any>> = {},
    const Gates extends Record<string, string> = {},
    const Roles extends readonly string[] = [],
  >(app: App<Variables, Changeable, Gates, Roles>): App<Variables, Changeable, Gates, Roles>;

  /** The app's config. Filled in by `endpoints.d.ts`. */
  export interface ConfigFile {}
  /** The values that app.config.ts declares. */
  export type Env = ConfigFile extends { config: { default: App<infer Variables, any, any, any> } }
    ? { readonly [Name in keyof Variables]: string }
    : Readonly<Record<string, string>>;
  /** The settings that app.config.ts declares. */
  export type Settings = ConfigFile extends { config: { default: App<any, infer Changeable, any, any> } }
    ? { readonly [Name in keyof Changeable]: GotOf<Changeable[Name]> }
    : Readonly<Record<string, any>>;
  /** Whether each feature that app.config.ts declares is on for whoever made the call. */
  export type Features = ConfigFile extends { config: { default: App<any, any, infer Gates, any> } }
    ? { readonly [Name in keyof Gates]: boolean }
    : Readonly<Record<string, boolean>>;
  /** One of the roles that app.config.ts declares. */
  export type Role = ConfigFile extends { config: { default: App<any, any, any, infer Roles> } }
    ? Roles[number]
    : string;
  /** Somebody who is signed in. */
  export interface User {
    /** Never changes, and is never given to anyone else. Store this in your tables. */
    readonly id: string;
    readonly email: string;
    readonly role: Role;
  }
  /** Who may call an endpoint: everyone, all who are signed in, or those with one of these roles. */
  export type Access = "public" | "user" | readonly Role[];
  /** Those that the front end can have. */
  export type PublicEnv = ConfigFile extends { config: { default: App<infer Variables, any, any, any> } }
    ? { readonly [Name in keyof Variables as Variables[Name] extends { public: true } ? Name : never]: string }
    : Readonly<Record<string, string>>;

  const types: unique symbol;
  const presence: unique symbol;

  /**
   * Describes JSON. `Got` is what arrives after the check, with defaults filled
   * in. `Given` is what may be sent.
   */
  export interface Schema<Got, Given = Got> {
    readonly [types]?: [Got, Given];
    readonly [presence]?: "required";
    /** For the people and agents who use this. */
    describe(text: string): this;
    optional(): Optional<Got, Given>;
    /** Used if the field is missing. */
    default(value: Given): WithDefault<Got, Given>;
    nullable(): Schema<Got | null, Given | null>;
  }
  /** A field that may be missing. */
  export interface Optional<Got, Given = Got> {
    readonly [types]?: [Got, Given];
    readonly [presence]?: "optional";
    describe(text: string): this;
  }
  export interface WithDefault<Got, Given = Got> {
    readonly [types]?: [Got, Given];
    readonly [presence]?: "default";
    describe(text: string): this;
  }
  export interface TextSchema extends Schema<string> {
    /** Characters. */
    min(length: number): this;
    max(length: number): this;
    /** Finds a match anywhere, unless the pattern has ^ and $. Cannot look ahead or back. */
    pattern(pattern: RegExp | string): this;
    email(): Schema<string>;
    /** http or https. */
    url(): Schema<string>;
    /** Such as "2026-01-31". */
    date(): Schema<string>;
    /** Such as "2026-01-31T10:00:00Z", which `toISOString()` writes. */
    dateTime(): Schema<string>;
  }
  export interface NumberSchema extends Schema<number> {
    min(least: number): this;
    max(most: number): this;
  }
  export interface ListSchema<Got, Given> extends Schema<Got[], Given[]> {
    min(length: number): this;
    max(length: number): this;
  }

  type Field = Schema<any, any> | Optional<any, any> | WithDefault<any, any>;
  type Fields = Record<string, Field>;
  type Flat<T> = { [K in keyof T]: T[K] } & {};
  type GotOf<F> = F extends { readonly [types]?: [infer Got, any] } ? Got : never;
  type GivenOf<F> = F extends { readonly [types]?: [any, infer Given] } ? Given : never;
  type GotFields<F extends Fields> = Flat<
    { [K in keyof F as F[K] extends Optional<any, any> ? never : K]: GotOf<F[K]> } & {
      [K in keyof F as F[K] extends Optional<any, any> ? K : never]?: GotOf<F[K]>;
    }
  >;
  type GivenFields<F extends Fields> = Flat<
    { [K in keyof F as F[K] extends Schema<any, any> ? K : never]: GivenOf<F[K]> } & {
      [K in keyof F as F[K] extends Schema<any, any> ? never : K]?: GivenOf<F[K]>;
    }
  >;

  export const schema: {
    string(): TextSchema;
    number(): NumberSchema;
    /** A whole number. */
    int(): NumberSchema;
    boolean(): Schema<boolean>;
    oneOf<const T extends [string, ...string[]] | [number, ...number[]]>(...values: T): Schema<T[number]>;
    array<S extends Schema<any, any>>(items: S): ListSchema<GotOf<S>, GivenOf<S>>;
    /** Fields that are not listed are refused. */
    object<F extends Fields>(fields: F): Schema<GotFields<F>, GivenFields<F>>;
    /** An object with any field names. */
    record<S extends Schema<any, any>>(
      values: S,
    ): Schema<Record<string, GotOf<S>>, Record<string, GivenOf<S>>>;
  };

  export type Via = "browser" | "token" | "agent";

  /** What a handler can use. */
  export interface Context<Input, Code extends string, Who extends Access = Access> {
    /** Has been checked. `null` if the endpoint has no `input` schema. */
    input: Input;
    /** Who made the call. `null` if nobody is signed in, which only "public" allows. */
    user: Who extends "public" ? User | null : User;
    /** How they made it: on the app's own pages, or with an API token. `null` for visitors. */
    via: Who extends "public" ? Via | null : Via;
    /** Makes one of the endpoint's `errors`. Use it as `throw error("unknown_sku")`. */
    error(code: Code): Error;
    /**
     * Sends a request to one of the hosts that app.config.ts allows. Throws if it
     * gets no answer. An answer with an error status does not throw.
     */
    fetch(url: string, options?: FetchOptions): Promise<FetchAnswer>;
    /** The app's database. Only for the tables that the endpoint declares under `db`. */
    db: Database;
    /** What app.config.ts declares under `env`. */
    env: Env;
    /** As they were when the call began. Front ends get them only from endpoints. */
    settings: Settings;
    /** Which features are on, as they were when the call began. */
    features: Features;
    crypto: Crypto;
    /** Writes a line to the server's log, as `console.log` does. `console.debug`, `warn` and `error` give lines other levels. */
    log(...values: unknown[]): void;
    /** Time spent waiting counts towards the time limit. */
    sleep(milliseconds: number): Promise<void>;
    /**
     * Records a metric that app.config.ts declares under `metrics`, such as
     * `track("total_spend", total)`. The value is a whole number, 1 if left out.
     * It counts only if the call succeeds. Labels never say who somebody is.
     */
    track(metric: string, value?: number, labels?: Record<string, string | number>): void;
  }

  /** What the function in seed.ts can use. */
  export interface SeedContext {
    /** All tables. A finished app never runs this. */
    db: Database;
    crypto: Crypto;
    log(...values: unknown[]): void;
  }
  /**
   * Fills new databases of `dev` and `test`, after all migrations. Must be the
   * default export of seed.ts. If it fails, the new database is not used.
   */
  export function defineSeed<Seed extends (context: SeedContext) => Promise<void>>(seed: Seed): Seed;

  /** A query. Make it with `sql`. */
  export interface Sql {
    readonly [query]: true;
  }
  const query: unique symbol;

  /** What a row can contain. Numbers are exact up to `Number.MAX_SAFE_INTEGER`. */
  export type SqlValue = string | number | null | Uint8Array<ArrayBuffer>;
  /** What a query can contain. `true` and `false` become 1 and 0. */
  export type SqlInput = string | number | boolean | null | Uint8Array | ArrayBuffer;

  /**
   * Writes a query, such as `sql\`SELECT * FROM orders WHERE id = ${id}\``. Values
   * are sent apart from the text, so they cannot change what the query does. Another
   * query can be a part of it.
   */
  export const sql: {
    (text: TemplateStringsArray, ...values: (SqlInput | Sql)[]): Sql;
    /** The name of a column or table, in quotes. */
    name(name: string): Sql;
    /** For query builders. Never put anything from a user into `text`. */
    text(text: string, values?: readonly SqlInput[]): Sql;
  };

  /** Throw a `DatabaseError`. The types of rows are not checked. */
  export interface Queries {
    /** All rows, at most 8 MB. */
    all<Row extends object = Record<string, SqlValue>>(query: Sql): Promise<Row[]>;
    /** The first row, or `null`. */
    first<Row extends object = Record<string, SqlValue>>(query: Sql): Promise<Row | null>;
    /** Returns how many rows it changed. */
    run(query: Sql): Promise<number>;
    /**
     * Runs all of them, or none if one fails. Nothing else changes between them.
     * Returns the rows of each.
     */
    batch<Rows extends object[] = Record<string, SqlValue>[]>(
      queries: readonly Sql[],
    ): Promise<{ [Place in keyof Rows]: Rows[Place][] }>;
  }

  /** What is written is complete when the promise is done, and then also survives a power cut. */
  export interface Database extends Queries {
    /**
     * For writes that depend on what was read. Keeps everything that `run` does with
     * `tx`, or nothing if it throws. No other endpoint writes meanwhile, so it can
     * take at most 1 second, and use nothing else that waits, such as `fetch`.
     * Needs a table in `db.write`.
     */
    transaction<Result>(run: (tx: Queries) => Promise<Result>): Promise<Result>;
  }

  export interface DatabaseError extends Error {
    name: "DatabaseError";
    /** Which rule of the table the query broke, if it did. */
    code: "unique" | "foreign_key" | "not_null" | "check" | "other";
  }

  /** Text counts as UTF-8. */
  export type Data = string | Uint8Array | ArrayBuffer;

  /** For results as text, use `toHex()` or `toBase64()`. */
  export interface Crypto {
    /** Good enough for keys and tokens. At most 65536. */
    randomBytes(length: number): Uint8Array<ArrayBuffer>;
    randomUUID(): string;
    /** Too fast for passwords, which anyone with the result could guess. */
    sha256(data: Data): Uint8Array<ArrayBuffer>;
    sha512(data: Data): Uint8Array<ArrayBuffer>;
    /** A signature that only someone with the key can make. */
    hmacSha256(key: Data, data: Data): Uint8Array<ArrayBuffer>;
    hmacSha512(key: Data, data: Data): Uint8Array<ArrayBuffer>;
    /** For signatures and tokens, since `===` takes longer the more is right. */
    timingSafeEqual(a: Data, b: Data): boolean;
  }

  export interface FetchOptions {
    /** "GET" if left out. */
    method?: "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS";
    headers?: Record<string, string>;
    /** At most 1 MB. For JSON, use `JSON.stringify` and set the header "content-type". */
    body?: string | Uint8Array | ArrayBuffer;
  }

  /** At most 8 MB, and already complete. */
  export interface FetchAnswer {
    readonly status: number;
    /** Whether the status is from 200 to 299. */
    readonly ok: boolean;
    /** By their lowercase names. */
    readonly headers: Readonly<Record<string, string | undefined>>;
    /** Throws if it is not UTF-8. */
    text(): Promise<string>;
    /** Comes from another server, so check it before relying on it. */
    json(): Promise<any>;
    bytes(): Promise<Uint8Array>;
  }

  export interface Endpoint<
    Name extends string,
    Input,
    InputGiven,
    Output,
    OutputGiven,
    Code extends string,
    Who extends Access,
  > {
    /** Unique in the app, such as "orders.create". */
    name: Name;
    description?: string;
    /** "POST" if left out. "GET" and "DELETE" take their input from the address. */
    method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
    path: `/${string}`;
    /** Who may call it: "public", "user" for all who are signed in, or roles such as `["staff"]`. */
    access: Who;
    /** Anything else is refused before the handler runs. */
    input?: Schema<Input, InputGiven>;
    /** Returning anything else is an error, so that nothing gets out by accident. */
    output?: Schema<Output, OutputGiven>;
    /**
     * What can go wrong in normal use, by a code such as "unknown_sku". Whoever
     * made the request gets the code and the message.
     */
    errors?: Record<Code, { /** From 400 to 499. */ status: number; message: string }>;
    /**
     * What API tokens and agents need to call it, from `scopes` in app.config.ts.
     * Without one, they cannot. With one that is only for reading, it can change nothing.
     */
    scope?: `${string}:${string}`;
    /** Whether agents can use it on behalf of a user. Needs a `description` and a `scope`. */
    mcp?: { expose: true; /** Changes nothing. */ readOnly?: boolean } | { expose: false };
    /**
     * The tables and views it uses, also through triggers and views. It can use no
     * others. An endpoint with the method "GET" or `readOnly` can only read.
     */
    db?: { read?: string[]; /** Can be read too. */ write?: string[] };
    limits?: {
      /** Including time spent waiting. 5 if left out, and at most 60. */
      seconds?: number;
      /** For objects and text, and as much again for binary data. From 64, if left out, to 512. */
      memoryMB?: number;
      /** The largest request. 1024 if left out, and at most 8192. */
      bodyKB?: number;
      /** How many calls can run at once, on this server. Half of what it can run if left out. */
      atOnce?: number;
      /**
       * How many calls each client can make in a minute, also all at once. 300 if
       * left out. Others get status 429.
       */
      perMinute?: number;
    };
    /**
     * Skips making a fresh copy of the app for every request, which is faster.
     * Variables outside the handler then keep what earlier requests put there, also
     * those of other users. Only for endpoints that do not store anything there.
     */
    reuse?: boolean;
    /** Runs in a fresh copy of the app for every request, unless `reuse` is set. */
    handler(context: Context<NoInfer<Input>, NoInfer<Code>, NoInfer<Who>>): NoInfer<OutputGiven> | Promise<NoInfer<OutputGiven>>;
  }

  export function defineEndpoint<
    const Name extends string,
    Input = null,
    InputGiven = null,
    Output = null,
    OutputGiven = null | undefined | void,
    Code extends string = never,
    const Who extends Access = Access,
  >(
    endpoint: Endpoint<Name, Input, InputGiven, Output, OutputGiven, Code, Who>,
  ): Defined<Name, InputGiven, Output>;

  const defined: unique symbol;

  /** An endpoint, as its callers see it. */
  export interface Defined<Name extends string, Input, Output> {
    readonly [defined]: { name: Name; input: Input; output: Output };
  }

  /** The app's files with endpoints. Filled in by `endpoints.d.ts`. */
  export interface EndpointFiles {}

  // A file that is not finished, or does not use `defineEndpoint`, must not turn
  // the others into `any`.
  type IsAny<T> = 0 extends 1 & T ? true : false;
  type NameIn<File> = File extends { default: infer Endpoint }
    ? IsAny<Endpoint> extends true
      ? never
      : Endpoint extends Defined<infer Name, any, any>
        ? string extends Name
          ? never
          : Name
        : never
    : never;

  /** What each endpoint takes and returns, by its name. */
  export type Endpoints = {
    [File in keyof EndpointFiles as NameIn<EndpointFiles[File]>]: EndpointFiles[File] extends {
      default: Defined<any, infer Input, infer Output>;
    }
      ? { input: Input; output: Output }
      : never;
  };
  /** The input can be left out if nothing in it is required. */
  export type InputOf<Name extends keyof Endpoints> = null extends Endpoints[Name]["input"]
    ? [input?: Endpoints[Name]["input"]]
    : {} extends Endpoints[Name]["input"]
      ? [input?: Endpoints[Name]["input"]]
      : [input: Endpoints[Name]["input"]];
}

declare module "loyal-server/client" {
  import type { Endpoints, InputOf, PublicEnv, User } from "loyal-server";

  /**
   * The values that app.config.ts declares as `public`, as they are on the server
   * that sent the page.
   */
  export const env: PublicEnv;

  /** Who is signed in, or `null`. Asks the server every time. */
  export function getUser(): Promise<User | null>;
  /** Goes to the server's page for signing in, and then back to this one. */
  export function signIn(): void;
  /** Ends this session. Then show the page for visitors, such as with `location.reload()`. */
  export function signOut(): Promise<void>;

  /**
   * Light or dark, as this person chose for this app in this browser, or
   * "system" without a choice.
   */
  export function getTheme(): "system" | "light" | "dark";
  /**
   * Chooses light or dark, or "system" to follow the device. Pages that link
   * /_app/theme.css and load /_app/theme.js show it, and so do the server's own.
   */
  export function setTheme(choice: "system" | "light" | "dark"): void;

  /**
   * Records something that happened in the page, once. The metric must say
   * `from: "page"` in app.config.ts. Anyone can send these, so they are for
   * funnels, not for money.
   */
  export function track(name: string): void;

  /** Calls an endpoint by its name. Throws a `CallError` if that fails. */
  export function call<Name extends keyof Endpoints>(
    name: Name,
    ...rest: [...input: InputOf<Name>, options?: { /** Stops the call. */ signal?: AbortSignal }]
  ): Promise<Endpoints[Name]["output"]>;

  export class CallError extends Error {
    /**
     * One of the endpoint's own `errors`, or one that every endpoint can have, such
     * as "invalid_input", "internal", "time_limit" or "busy". It is "unreachable"
     * without a connection.
     */
    readonly code: string;
    /** The HTTP status, or 0 without a connection. */
    readonly status: number;
    /** What is wrong with the input, such as `{ path: "lines[0].sku", message: "is missing" }`. */
    readonly problems: { path: string; message: string }[];
    /** Why the handler failed. Only `dev` tells. */
    readonly detail?: string;
    /** Finds the request in the server's log. Missing if the server was not reached. */
    readonly requestId?: string;
  }
}

declare module "loyal-server/test" {
  import type { Database, Endpoints, Features, InputOf, Role, Settings } from "loyal-server";

  export interface Failure {
    code: string;
    message: string;
    status: number;
    /** What is wrong with the input, such as `{ path: "lines[0].sku", message: "is missing" }`. */
    problems?: { path: string; message: string }[];
    /** Why a handler failed. Only tests and `dev` see this. */
    detail?: string;
  }
  /** A metric that a call recorded. */
  export interface Recorded {
    name: string;
    value: number;
    labels: Record<string, string>;
  }
  export type Result<Output> =
    | { output: Output; error?: undefined; tracked?: Recorded[] }
    | { output?: undefined; error: Failure; tracked?: undefined };

  export interface FetchRequest {
    url: string;
    method: string;
    /** By their lowercase names. */
    headers: Record<string, string>;
    /** Text, or base64 if it is not UTF-8. */
    body: string;
  }
  export interface Answer {
    /** 200 if left out. */
    status?: number;
    headers?: Record<string, string>;
    body?: string | Uint8Array;
    /** Instead of `body`. */
    json?: unknown;
  }

  export interface Caller {
    /**
     * Calls an endpoint by its name, with its own method and path. To test input
     * that is wrong on purpose, put `// @ts-expect-error` above it.
     */
    call<Name extends keyof Endpoints>(
      name: Name,
      ...input: InputOf<Name>
    ): Promise<Result<Endpoints[Name]["output"]>>;
  }

  export interface AgentCaller {
    /**
     * Calls a tool as an agent does, through the same gates: the user's role, the
     * agent's scopes and the endpoint's own checks. What the agent would get as an
     * error is thrown, with the message that the agent sees.
     */
    call<Name extends keyof Endpoints>(
      name: Name,
      ...input: InputOf<Name>
    ): Promise<Endpoints[Name]["output"]>;
  }

  export interface TestContext {
    /** Its own `call` is that of a visitor who is not signed in. */
    app: Caller & {
      /**
       * Calls as a user with this role. The user's id is "dev-" and the name, which is
       * the role if left out. Use names to have several users with one role.
       */
      as(role: Role, name?: string): Caller;
      /** Calls with an API token of this user, which has these scopes. */
      withToken(role: Role, scopes: `${string}:${string}`[], name?: string): Caller;
      /** An agent that this user has connected, with these scopes. */
      agentFor(role: Role, options: { scopes: `${string}:${string}`[]; name?: string }): AgentCaller;
      /**
       * Changes settings and features, such as `{ newCheckout: true }`, until the end
       * of this test. Each test starts with the defaults. A feature can also be on for
       * a role, such as "staff", or a share of users, such as "20%".
       */
      set(
        values: Partial<Settings> & { [Name in keyof Features]?: boolean | Role | `${number}%` },
      ): Promise<void>;
      /**
       * Answers what the app sends with `fetch`. Without this, every `fetch` fails:
       * tests never reach other servers.
       */
      onFetch(answer: (request: FetchRequest) => Answer | undefined | Promise<Answer | undefined>): void;
    };
    /**
     * The app's database, with all tables. Each test file starts with a fresh one,
     * which the tests in it share.
     */
    db: Database;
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
