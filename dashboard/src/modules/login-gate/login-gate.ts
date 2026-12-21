import type { Signed } from "@ployz/sdk";
import { base64url, hex } from "#/lib/bytes";
import { approve } from "#/modules/passkeys/passkey-approval";

/** Where a Server's sign-in page sends a visitor: `#host=…&cluster=…&to=…` (ployzd `ingress/login.rs`). */
export type LoginPlace = { readonly host: string; readonly cluster: string; readonly to: string };

const HOSTNAME = /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/u;
const CLUSTER_KEY = /^[A-Za-z0-9+/]{43}=$/u;
// The same rule as the Server's `same_site_path`: one leading slash, printable ASCII, no backslash.
const SAME_SITE_PATH = /^\/(?![/\\])[!-[\]-~]*$/u;

/** The sign-in a Server's link names, or null when any part isn't what a Server writes. */
export function loginPlace(fragment: string): LoginPlace | null {
  const fields = new URLSearchParams(fragment.replace(/^#/u, ""));
  const host = fields.get("host") ?? "";
  const cluster = fields.get("cluster") ?? "";
  const to = fields.get("to") ?? "/";
  if (!HOSTNAME.test(host) || !CLUSTER_KEY.test(cluster)) return null;
  return { host, cluster, to: to.length <= 4096 && SAME_SITE_PATH.test(to) ? to : "/" };
}

/** The Server's own page that posts `approval` to its callback, the one `ployz open` uses. Only ever `place.host`. */
export function callbackUrl(place: LoginPlace, approval: Signed): string {
  const fragment = new URLSearchParams({ approval: base64url(new TextEncoder().encode(JSON.stringify(approval))), to: place.to });
  return `https://${place.host}/.ployz/callback#${fragment.toString()}`;
}

/** One passkey tap: the passkey's own answer to a sign-in to `place.host`, which the Servers check in full. */
export async function approveLogin(place: LoginPlace): Promise<Signed> {
  const { loginApprovalBody } = await import("@ployz/sdk/authority");
  return approve({
    purpose: "workflow",
    card: "skipped",
    answer: (sign) => sign(loginApprovalBody({
      cluster: place.cluster,
      hostname: place.host,
      nonce: hex(crypto.getRandomValues(new Uint8Array(16))),
      issued_at: Date.now(),
      signer: "passkey",
    })),
  });
}
