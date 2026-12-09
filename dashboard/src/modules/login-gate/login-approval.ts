import type { Signed } from "@ployz/sdk";
import { hex } from "#/lib/bytes";
import { type HeldSession, liveSession, type SessionPlace, type Signer, signInSession } from "#/modules/passkeys/browser-session";
import { signWithPasskey } from "#/modules/passkeys/passkey-statement";

const LOGIN_LIFETIME_MS = 2 * 60 * 1000;

type LoginTerms = { cluster: string; hostname: string; nonce: string; issued_at: number; signer: Signer };

function loginApprovalBody(terms: LoginTerms): string {
  const { cluster, hostname, nonce, issued_at, signer } = terms;
  return JSON.stringify({ cluster, expires_at: issued_at + LOGIN_LIFETIME_MS, hostname, issued_at, nonce, signer });
}

const draft = (cluster: string, hostname: string) => (signer: Signer) => loginApprovalBody({
  cluster, hostname, nonce: hex(crypto.getRandomValues(new Uint8Array(16))), issued_at: Date.now(), signer,
});

export const loginSession = (place: SessionPlace): Promise<HeldSession | null> => liveSession(place);

export function signLogin(cluster: string, hostname: string, session: HeldSession | null): Promise<Signed> {
  const body = draft(cluster, hostname);
  return session === null ? signWithPasskey(body("passkey"), "workflow") : signInSession(session, body("session"), "workflow");
}

export function callbackTarget(to: string | undefined) {
  return to !== undefined && to.startsWith("/") && !to.startsWith("//") && !to.includes("\\") ? to : "/";
}

export function postLogin(hostname: string, approval: Signed, to: string) {
  const form = document.createElement("form");
  form.method = "POST";
  form.action = `https://${hostname}/.ployz/callback`;
  for (const [name, value] of [["approval", JSON.stringify(approval)], ["to", to]] as const) {
    const input = document.createElement("input");
    input.type = "hidden";
    input.name = name;
    input.value = value;
    form.append(input);
  }
  document.body.append(form);
  form.submit();
}
