/**
 * A restore as the browser approves it: the Restore step names the Cluster, the one Server, the snapshot and the new
 * Volume with a birth made here, written by the ployz-core code the Server checks it with, and the person's passkey
 * answers it with one prompt. Cloud only carries it to the Server and then into the Config Store.
 */
import type { QueryClient } from "@tanstack/react-query";
import type { CopyTerms, MachineId, OperationId, Signed, VolumeBirth } from "@ployz/sdk";
import { copyStep } from "@ployz/sdk/authority";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

const APPROVAL_WINDOW_MS = 10 * 60_000;
const UNREAD = "Couldn't read your cluster. Try again.";

export class RestoreNotApproved extends Error {}

/** What a restore copies, from where to where, as its staging named it. */
export type RestoreTerms = {
  readonly namespace: string;
  readonly machine: MachineId;
  readonly source: string;
  /** The birth the source's points carry; null for data from before births. */
  readonly sourceBirth: VolumeBirth | null;
  readonly into: string;
  /** The new Volume's birth, minted once when the restore was staged, so every retry signs the same copy. */
  readonly birth: VolumeBirth;
  readonly point: { readonly guid: string; readonly takenAtSeconds: number };
};

/** The person's passkey approval of `terms`, as the Signed step a SeedCopy and `record_restore` both carry. */
export async function approvedRestore(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms): Promise<Signed> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new RestoreNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new RestoreNotApproved(UNREAD);
  const now = Date.now();
  const copy: CopyTerms = {
    cluster: fresh.sealing.publicKey,
    namespace: terms.namespace,
    machine: terms.machine,
    source: terms.source,
    point: terms.point.guid,
    taken_at: terms.point.takenAtSeconds * 1000,
    into: terms.into,
    birth: terms.birth,
    // SAFETY: an OperationId is 32 lowercase hex digits, which a UUID without its dashes is; the Server spends it once.
    operation: crypto.randomUUID().replaceAll("-", "") as OperationId,
    issued_at: now,
    expires_at: now + APPROVAL_WINDOW_MS,
  };
  if (terms.sourceBirth !== null) copy.source_birth = terms.sourceBirth;
  const draft = copyStep(copy);
  try {
    return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new RestoreNotApproved(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new RestoreNotApproved("Your passkey didn't answer. Try again.");
    throw new RestoreNotApproved("Your browser couldn't use a passkey here.");
  }
}
