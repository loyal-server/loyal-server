// The last queries of this browser, until the admin signs out.
const KEY = "loyal-server-queries";
const MOST = 10;

export function queries(): string[] {
  try {
    const found: unknown = JSON.parse(localStorage.getItem(KEY) ?? "[]");
    return Array.isArray(found) ? found.filter((one): one is string => typeof one === "string") : [];
  } catch {
    return [];
  }
}

export function remember(sql: string): void {
  try {
    localStorage.setItem(KEY, JSON.stringify([sql, ...queries().filter((one) => one !== sql)].slice(0, MOST)));
  } catch {
    // A browser that keeps nothing.
  }
}

export function forget(): void {
  try {
    localStorage.removeItem(KEY);
  } catch {
    // A browser that keeps nothing.
  }
}
