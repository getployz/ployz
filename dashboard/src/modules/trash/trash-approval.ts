import type { QueryClient } from "@tanstack/react-query";
import type { TrashAction } from "@ployz/sdk";
import { Schema } from "effect";
import { trashApprovalBody } from "@ployz/sdk/authority";
import { rustMachineIdSchema } from "#/lib/schema";
import { type Approval, approve, type SessionOwner } from "#/modules/passkeys/browser-session";
import { freshSealing } from "#/modules/sealing/sealing.queries";

/** Why the approval couldn't be made, in words the page shows as they are. */
export class TrashNotApproved extends Error {}

const UNREAD = "Couldn't read your cluster. Try again.";

export async function approvedTrash(
  queryClient: QueryClient, organizationSlug: string, owner: SessionOwner | null, machine: string, action: TrashAction, ids: readonly string[],
): Promise<Approval<string>> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new TrashNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new TrashNotApproved(UNREAD);
  const cluster = fresh.sealing.publicKey;
  const id = Schema.decodeUnknownSync(rustMachineIdSchema)(machine);
  return approve({
    owner, cluster, purpose: "workflow",
    answer: async (signer, sign) =>
      JSON.stringify(await sign(trashApprovalBody({ cluster, machine: id, action, ids: [...ids], issued_at: Date.now(), signer }))),
  });
}
