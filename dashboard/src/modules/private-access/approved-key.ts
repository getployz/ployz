/**
 * Turning Private Access on as the browser does it: the auth key is sealed to the Cluster here, and the person's passkey
 * answers an approval of that sealed key with a prompt of its own. Cloud relays both. It never sees the key, and a
 * Server places a router only for the sealed key the passkey approved.
 */
import type { QueryClient } from "@tanstack/react-query";
import type { KeyApproval, PrivateAccessOn } from "@ployz/sdk";
import { freshSealing } from "#/modules/sealing/sealing.queries";
import { approve } from "#/modules/passkeys/browser-session";
import { SealError } from "#/modules/sealing/seal-error";

const UNSEALED = "Couldn't seal the key, so nothing was sent. Try again.";

/** What a browser sends: the sealed key, with its passkey's answer. A browser never signs as a Device. */
export type BrowserOn = Omit<PrivateAccessOn, "approval"> & { approval?: Extract<KeyApproval, { passkey: unknown }> };

/** Why the key couldn't be sealed or approved, in words the form shows as they are. */
export class KeyNotApproved extends Error {}

/** `authKey` sealed to the Organization's Cluster, read afresh, with the person's passkey approval of that sealed key. */
export async function sealAndApprove(queryClient: QueryClient, organizationSlug: string, authKey: string): Promise<BrowserOn> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new KeyNotApproved(UNSEALED));
  if (fresh.sealing.state !== "ready") throw new KeyNotApproved("Add a server to turn private access on.");
  return approvedKey(fresh.sealing, authKey);
}

/**
 * `authKey` sealed for the Cluster whose identity is `cluster.publicKey`, with the person's passkey approval of exactly
 * that sealed key.
 */
export async function approvedKey(
  cluster: { readonly publicKey: string },
  authKey: string,
  now = Date.now(),
): Promise<BrowserOn> {
  const { privateAccessApprovalBody, sealPlatform } = await import("@ployz/sdk/authority");
  const { publicKey } = cluster;
  let sealed: string;
  try {
    sealed = sealPlatform(publicKey, "private-access", authKey.trim());
  } catch (error) {
    throw new KeyNotApproved(error instanceof SealError ? error.message : UNSEALED);
  }
  const { answer } = await approve({
    owner: null, cluster: publicKey, purpose: "workflow", signers: "passkey",
    answer: (signer, sign) => sign(privateAccessApprovalBody({ cluster: publicKey, sealed_auth_key: sealed, issued_at: now, signer })),
  });
  const assertion = answer.assertions?.[0];
  if (assertion === undefined) throw new KeyNotApproved(UNSEALED);
  return { sealed_auth_key: sealed, approval: { passkey: { body: answer.body, assertion } } };
}
