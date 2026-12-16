declare module "script-server" {
  export function defineEndpoint<T extends { name: string; handler(context: { input: unknown; log(text: string): void }): unknown }>(endpoint: T): T;
}
declare module "*.module.css" {
  const names: Record<string, string>;
  export default names;
}
declare module "*.css";
