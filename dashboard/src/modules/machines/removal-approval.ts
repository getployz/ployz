/**
 * A Server's removal as the browser approves it: the approval names the Cluster and the one Server that goes, written
 * here by the ployz-core code the Servers check it with, and the person's passkey answers it with a prompt of its own.
 * Cloud only carries it. The Server that forgets acts only on the Server the passkey signed for.
 */
import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { removalApprovalBody } from "@ployz/sdk/authority";
import { rustMachineIdSchema } from "#/lib/schema";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

/** Why the approval couldn't be made, in words the page shows as they are. */
export class RemovalNotApproved extends PasskeyDeclined {}

const UNREAD = "Couldn't read your cluster. Try again.";

/** A fresh operation ID, for an approval that is part of nothing else. */
export const removalOperation = () => crypto.randomUUID().replaceAll("-", "");

/** The person's passkey approval of removing `machine` from the Cluster `cluster`, as part of `operation`. */
export async function approveRemoval(cluster: { readonly publicKey: string }, machine: MachineId, operation: string, now = Date.now()): Promise<Signed> {
  const body = removalApprovalBody({ cluster: cluster.publicKey, machine, operation, issued_at: now, signer: "passkey" });
  try {
    return await signWithPasskey(body, "workflow");
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new RemovalNotApproved(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new RemovalNotApproved("Your passkey didn't answer. Try again.");
    throw new RemovalNotApproved("Your browser couldn't use a passkey here.");
  }
}

/** [`approveRemoval`] for the Organization's Cluster, read afresh. */
export async function approvedRemoval(queryClient: QueryClient, organizationSlug: string, machine: string, operation = removalOperation()) {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new RemovalNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new RemovalNotApproved(UNREAD);
  return approveRemoval(fresh.sealing, Schema.decodeUnknownSync(rustMachineIdSchema)(machine), operation);
}
