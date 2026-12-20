// The admin API. Changes are JSON, which pages of other sites cannot send.

export class ApiError extends Error {
  constructor(
    message: string,
    readonly code: string,
    readonly status: number,
  ) {
    super(message);
  }
}

async function answer<T>(response: Response): Promise<T> {
  const json = await response.json().catch(() => null);
  if (!response.ok) {
    const error = json?.error ?? {};
    throw new ApiError(error.message ?? "Something went wrong. Try again", error.code ?? "", response.status);
  }
  return json as T;
}

export async function get<T>(path: string): Promise<T> {
  return answer<T>(await fetch(path, { headers: { accept: "application/json" } }));
}

export async function post<T>(path: string, body: unknown = {}): Promise<T> {
  const response = await fetch(path, {
    method: "POST",
    headers: { "content-type": "application/json", accept: "application/json" },
    body: JSON.stringify(body),
  });
  return answer<T>(response);
}

export type Role = "viewer" | "admin" | "owner";

export interface Admin {
  id: string;
  name: string;
  role: Role;
}

export interface Advisory {
  id: string;
  summary: string;
  url?: string;
}

export interface News {
  problems: Advisory[];
  newer: string | null;
}

export interface State {
  app: string;
  version: string;
  runtime: string;
  /// The day that the runtime's release was made, such as 2026-12-18.
  released: string | null;
  /// What the advisory file of the newest release says of this runtime.
  news: News | null;
  environment: string | null;
  production: boolean;
  admin: Admin | null;
  gate: { signIn: boolean; firstAdmin?: boolean };
  /// Whether the theme has one.
  logo: boolean;
}
