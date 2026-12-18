import type { Signed } from "@ployz/sdk";
import { hex } from "#/lib/bytes";
import { type Approval, approve, liveSession, type SessionPlace } from "#/modules/passkeys/browser-session";

export const loginSession = (place: SessionPlace) => liveSession(place);

export async function approveLogin(place: SessionPlace, hostname: string): Promise<Approval<Signed>> {
  const { loginApprovalBody } = await import("@ployz/sdk/authority");
  const { cluster, ...owner } = place;
  return approve({
    owner, cluster, purpose: "workflow",
    answer: (signer, sign) => sign(loginApprovalBody({ cluster, hostname, nonce: hex(crypto.getRandomValues(new Uint8Array(16))), issued_at: Date.now(), signer })),
  });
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
