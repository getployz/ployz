/**
 * A Retire as the browser approves it: the step names the Cluster, the one Server a confirmation went past, the
 * Service's birth and the Baton number it holds there, written by the ployz-core code that Server checks it with, and
 * the person's passkey answers it with one prompt. Cloud only carries it to that Server.
 */
import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, OperationId, ServiceBirth, Signed } from "@ployz/sdk";
import { retireStep } from "@ployz/sdk/authority";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

const APPROVAL_WINDOW_MS = 10 * 60_000;
const UNREAD = "Couldn't read your cluster. Try again.";

export class RetireNotApproved extends Error {}

/** The person's passkey approval of retiring the old copy `birth` holds on `machine` at Baton `number`, as JSON text. */
export async function approvedRetire(queryClient: QueryClient, organizationSlug: string, old: {
  readonly machine: MachineId;
  readonly birth: ServiceBirth;
  readonly number: number;
}): Promise<string> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new RetireNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new RetireNotApproved(UNREAD);
  const now = Date.now();
  const draft = retireStep({
    cluster: fresh.sealing.publicKey,
    namespace: old.birth.namespace,
    machine: old.machine,
    birth: old.birth,
    number: old.number,
    // SAFETY: an OperationId is 32 lowercase hex digits, which a UUID without its dashes is; the Server spends it once.
    operation: crypto.randomUUID().replaceAll("-", "") as OperationId,
    issued_at: now,
    expires_at: now + APPROVAL_WINDOW_MS,
  });
  try {
    const approval: Signed = { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
    return JSON.stringify(approval);
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new RetireNotApproved(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new RetireNotApproved("Your passkey didn't answer. Try again.");
    throw new RetireNotApproved("Your browser couldn't use a passkey here.");
  }
}
