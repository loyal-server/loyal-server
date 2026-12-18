// Passkeys, which are the only way for admins to sign in.
import { type Admin, post } from "./api.ts";

const bytes = (text: string) =>
  Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
const text = (buffer: ArrayBuffer) =>
  btoa(String.fromCharCode(...new Uint8Array(buffer)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

export const hasPasskeys = () => "PublicKeyCredential" in window;

/// What browsers say, in words for people.
export function problem(error: unknown): string {
  const name = error instanceof Error ? error.name : "";
  if (name === "NotAllowedError") return "Cancelled, or this device has no passkey for this dashboard";
  if (name === "InvalidStateError") return "This device has a passkey for this admin already";
  if (name === "SecurityError") return "Open the dashboard at localhost, or at its own HTTPS address";
  return error instanceof Error ? error.message : String(error);
}

export async function signIn(): Promise<Admin> {
  const { publicKey } = await post<{ publicKey: any }>("/api/sign-in/options", { for: "sign-in" });
  publicKey.challenge = bytes(publicKey.challenge);
  const used = (await navigator.credentials.get({ publicKey })) as PublicKeyCredential;
  const answer = used.response as AuthenticatorAssertionResponse;
  const done = await post<{ admin: Admin }>("/api/sign-in/passkey", {
    id: text(used.rawId),
    clientDataJson: text(answer.clientDataJSON),
    authenticatorData: text(answer.authenticatorData),
    signature: text(answer.signature),
    userHandle: answer.userHandle ? text(answer.userHandle) : null,
  });
  return done.admin;
}

/// Uses up the code.
export async function join(code: string, name: string): Promise<Admin> {
  const { publicKey } = await post<{ publicKey: any }>("/api/sign-in/options", { for: "join", code, name });
  publicKey.challenge = bytes(publicKey.challenge);
  publicKey.user.id = bytes(publicKey.user.id);
  for (const one of publicKey.excludeCredentials) one.id = bytes(one.id);
  const made = (await navigator.credentials.create({ publicKey })) as PublicKeyCredential;
  const response = made.response as AuthenticatorAttestationResponse;
  const done = await post<{ admin: Admin }>("/api/sign-in/join", {
    clientDataJson: text(response.clientDataJSON),
    attestationObject: text(response.attestationObject),
  });
  return done.admin;
}
