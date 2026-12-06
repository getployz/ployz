import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { removalApprovalBody } from "@ployz/sdk/authority";
import { rustMachineIdSchema } from "#/lib/schema";
import { PasskeyDeclined, passkeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

const UNREAD = "Couldn't read your cluster. Try again.";

export const removalOperation = () => crypto.randomUUID().replaceAll("-", "");

export async function signRemoval(cluster: { readonly publicKey: string }, machine: MachineId, operation: string, now = Date.now()): Promise<Signed> {
  const body = removalApprovalBody({ cluster: cluster.publicKey, machine, operation, issued_at: now, signer: "passkey" });
  try {
    return await signWithPasskey(body, "workflow");
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

export async function signRemovalInOrganization(queryClient: QueryClient, organizationSlug: string, machine: string, operation = removalOperation()) {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new PasskeyDeclined({ message: UNREAD }));
  if (fresh.sealing.state !== "ready") throw new PasskeyDeclined({ message: UNREAD });
  return signRemoval(fresh.sealing, Schema.decodeUnknownSync(rustMachineIdSchema)(machine), operation);
}
