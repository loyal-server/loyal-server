// Passkeys on the server's own pages. Without this script, or without passkeys
// in the browser, their buttons stay hidden.
const bytes = (text) =>
  Uint8Array.from(atob(text.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
const text = (buffer) =>
  btoa(String.fromCharCode(...new Uint8Array(buffer)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

async function post(path, body) {
  const response = await fetch(path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const json = await response.json().catch(() => null);
  if (!response.ok) throw new Error(json?.error?.message ?? "Something went wrong. Try again");
  return json;
}

function show(problem) {
  const place = document.querySelector("#passkey-problem");
  place.textContent = problem;
  place.hidden = false;
}

async function signIn(button) {
  const { publicKey } = await post("/auth/passkey/options", { for: "sign-in" });
  publicKey.challenge = bytes(publicKey.challenge);
  const used = await navigator.credentials.get({ publicKey });
  const answer = used.response;
  const done = await post("/auth/passkey/sign-in", {
    id: text(used.rawId),
    clientDataJson: text(answer.clientDataJSON),
    authenticatorData: text(answer.authenticatorData),
    signature: text(answer.signature),
    userHandle: answer.userHandle ? text(answer.userHandle) : null,
    next: button.dataset.next ?? "/",
  });
  location.assign(done.next);
}

async function add() {
  const { publicKey } = await post("/auth/passkey/options", { for: "add" });
  publicKey.challenge = bytes(publicKey.challenge);
  publicKey.user.id = bytes(publicKey.user.id);
  for (const one of publicKey.excludeCredentials) one.id = bytes(one.id);
  const made = await navigator.credentials.create({ publicKey });
  await post("/auth/passkey/add", {
    clientDataJson: text(made.response.clientDataJSON),
    attestationObject: text(made.response.attestationObject),
  });
  location.assign("/auth/account?passkey");
}

if (window.PublicKeyCredential) {
  for (const button of document.querySelectorAll("[data-passkey]")) {
    button.hidden = false;
    button.addEventListener("click", async () => {
      button.disabled = true;
      try {
        await (button.dataset.passkey === "add" ? add() : signIn(button));
      } catch (problem) {
        show(
          problem.name === "NotAllowedError"
            ? "Cancelled, or this device has no passkey for this app"
            : problem.name === "InvalidStateError"
              ? "This device has a passkey for your account already"
              : problem.message,
        );
      } finally {
        button.disabled = false;
      }
    });
  }
}
