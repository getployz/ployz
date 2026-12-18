import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, TrashAction, VolumeBirth } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { type Approval, approve, type SessionOwner } from "#/modules/passkeys/browser-session";
import { freshSealing } from "#/modules/sealing/sealing.queries";
import { checkRestoreBirth } from "#/modules/volumes/approval";

/** Why the approval couldn't be made, in words the page shows as they are. */
export class TrashNotApproved extends Error {}

const UNREAD = "Couldn't read your cluster. Try again.";

export async function approvedTrash(
  queryClient: QueryClient, organizationSlug: string, owner: SessionOwner | null, machine: string, action: TrashAction, ids: readonly string[],
): Promise<Approval<string>> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new TrashNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new TrashNotApproved(UNREAD);
  const cluster = fresh.sealing.publicKey;
  const { trashApprovalBody } = await import("@ployz/sdk/authority");
  const id = Schema.decodeUnknownSync(rustMachineIdSchema)(machine);
  return approve({
    owner, cluster, purpose: "workflow",
    answer: async (signer, sign) =>
      JSON.stringify(await sign(trashApprovalBody({ cluster, machine: id, action, ids: [...ids], issued_at: Date.now(), signer }))),
  });
}

export type TrashIntoApprovalTerms = {
  readonly machine: MachineId;
  readonly id: string;
  readonly namespace: string;
  readonly into: string;
  readonly birth: VolumeBirth;
};

/**
 * Signs a `TrashIntoApproval` with a fresh passkey prompt (`owner: null`, `signers: "passkey"`),
 * never a 15-minute browser session, because `Ask::TrashInto` requires lasting authority.
 */
export async function approvedTrashInto(
  queryClient: QueryClient,
  organizationSlug: string,
  terms: TrashIntoApprovalTerms,
): Promise<Approval<string>> {
  checkRestoreBirth(terms.birth, terms.machine);
  const fresh = await freshSealing(queryClient, organizationSlug, () => new TrashNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new TrashNotApproved(UNREAD);
  const cluster = fresh.sealing.publicKey;
  const { trashIntoApprovalBody } = await import("@ployz/sdk/authority");
  const machine = Schema.decodeUnknownSync(rustMachineIdSchema)(terms.machine);
  return approve({
    owner: null,
    cluster,
    purpose: "workflow",
    signers: "passkey",
    answer: async (signer, sign) =>
      JSON.stringify(await sign(trashIntoApprovalBody({
        cluster,
        machine,
        id: terms.id,
        namespace: terms.namespace,
        into: terms.into,
        birth: terms.birth,
        issued_at: Date.now(),
        signer,
      }))),
  });
}
