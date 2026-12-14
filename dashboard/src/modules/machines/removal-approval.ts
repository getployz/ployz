import type { QueryClient } from "@tanstack/react-query";
import type { Signed } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { type Approval, approve, type SessionOwner } from "#/modules/passkeys/browser-session";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

const UNREAD = "Couldn't read your cluster. Try again.";

export const removalOperation = () => crypto.randomUUID().replaceAll("-", "");

export async function signRemovalInOrganization(
  queryClient: QueryClient, organizationSlug: string, machine: string, owner: SessionOwner | null, operation = removalOperation(),
): Promise<Approval<Signed> | null> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new PasskeyDeclined({ message: UNREAD }));
  if (fresh.sealing.state !== "ready") return null;
  const cluster = fresh.sealing.publicKey;
  const { removalApprovalBody } = await import("@ployz/sdk/authority");
  const id = Schema.decodeUnknownSync(rustMachineIdSchema)(machine);
  return approve({
    owner, cluster, purpose: "workflow",
    answer: (signer, sign) => sign(removalApprovalBody({ cluster, machine: id, operation, issued_at: Date.now(), signer })),
  });
}

export const sendRemoval = <R>(approval: Approval<Signed> | null, deliver: (approval: Signed | null) => Promise<R>): Promise<R> =>
  approval === null ? deliver(null) : approval.send(deliver);
