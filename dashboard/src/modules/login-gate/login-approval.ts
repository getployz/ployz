import type { Signed } from "@ployz/sdk";
import { hex } from "#/lib/bytes";
import { approve } from "#/modules/passkeys/passkey-approval";

export async function approveLogin(cluster: string, hostname: string): Promise<Signed> {
  const { loginApprovalBody } = await import("@ployz/sdk/authority");
  return approve({
    purpose: "workflow",
    answer: (sign) => sign(loginApprovalBody({ cluster, hostname, nonce: hex(crypto.getRandomValues(new Uint8Array(16))), issued_at: Date.now(), signer: "passkey" })),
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
