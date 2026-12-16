export interface Context<I> {
  input: I;
  log(message: unknown): void;
  sleep(ms: number): Promise<void>;
}
export interface Endpoint<I, O> {
  name: string;
  handler(context: Context<I>): O | Promise<O>;
}
export const defineEndpoint = <I, O>(endpoint: Endpoint<I, O>) => endpoint;
