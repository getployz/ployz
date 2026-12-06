import type { QueryClient } from "@tanstack/react-query";
import type { Signed } from "@ployz/sdk";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";
import { freshOperationId } from "#/modules/volumes/operation-id";

const APPROVAL_WINDOW_MS = 10 * 60_000;
const UNREAD = "Couldn't read your cluster. Try again.";

export class VolumeNotApproved extends Error {}

export async function approvalTerms(queryClient: QueryClient, organizationSlug: string) {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new VolumeNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new VolumeNotApproved(UNREAD);
  const now = Date.now();
  return { cluster: fresh.sealing.publicKey, operation: freshOperationId(), issued_at: now, expires_at: now + APPROVAL_WINDOW_MS };
}

export async function signStep(draft: { readonly step: Signed["body"]; readonly bundle: string }): Promise<Signed> {
  try {
    return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new VolumeNotApproved(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new VolumeNotApproved("Your passkey didn't answer. Try again.");
    throw new VolumeNotApproved("Your browser couldn't use a passkey here.");
  }
}
