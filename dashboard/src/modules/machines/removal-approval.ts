import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, Signed } from "@ployz/sdk";
import { Option, Schema } from "effect";
import { removalApprovalBody } from "@ployz/sdk/authority";
import { rustMachineIdSchema } from "#/lib/schema";
import { answeredInSession, answerInSession, dropSession, type SessionOwner, sessionOver } from "#/modules/passkeys/browser-session";
import { PasskeyDeclined, passkeyDeclined } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

const UNREAD = "Couldn't read your cluster. Try again.";

export const removalOperation = () => crypto.randomUUID().replaceAll("-", "");

export async function signRemoval(
  cluster: { readonly publicKey: string }, machine: MachineId, operation: string, owner: SessionOwner | null = null,
): Promise<Signed> {
  const place = owner === null ? null : { ...owner, cluster: cluster.publicKey };
  try {
    return await answerInSession(place, (signer) => removalApprovalBody({
      cluster: cluster.publicKey, machine, operation, issued_at: Date.now(), signer,
    }), "workflow");
  } catch (error) {
    throw passkeyDeclined(error);
  }
}

export async function signRemovalInOrganization(
  queryClient: QueryClient, organizationSlug: string, machine: string, operation = removalOperation(), owner: SessionOwner | null = null,
) {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new PasskeyDeclined({ message: UNREAD }));
  if (fresh.sealing.state !== "ready") return null;
  return signRemoval(fresh.sealing, Schema.decodeUnknownSync(rustMachineIdSchema)(machine), operation, owner);
}

export async function removeInSession<T>(
  owner: SessionOwner | null, approval: Signed | null, send: (approval: Signed | null) => Promise<T>, again: () => Promise<Signed | null>,
): Promise<T> {
  try {
    return await send(approval);
  } catch (error) {
    if (!answeredInSession(approval) || !(error instanceof Error) || !sessionOver(error.message)) throw error;
    const cluster = approval === null ? null : Option.getOrNull(decodeCluster(approval.body));
    if (owner !== null && cluster !== null) await dropSession({ ...owner, cluster: cluster.cluster });
    return send(await again());
  }
}

const decodeCluster = Schema.decodeUnknownOption(Schema.fromJsonString(Schema.Struct({ cluster: Schema.String })));
