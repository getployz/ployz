/**
 * A Mirror's removal as the browser approves it: the step names the Cluster, the Volume on its Server and exactly one
 * Mirror slot on another, written here by the ployz-core code the Servers check it with, and the person's passkey answers
 * it with one prompt. Cloud only carries it, so it removes no other Mirror.
 */
import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, OperationId, Placed, Signed } from "@ployz/sdk";
import { mirrorStopStep } from "@ployz/sdk/authority";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { PasskeyDeclined, signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { freshSealing } from "#/modules/sealing/sealing.queries";

/** How long the approval stays good: long enough to reach the Server, too short to keep. */
const APPROVAL_WINDOW_MS = 10 * 60_000;
const UNREAD = "Couldn't read your cluster. Try again.";

export class MirrorRemovalNotApproved extends Error {}

/** The person's passkey approval of stopping `mirror` of `volume`, which `volumeMachine` writes, as JSON text. */
export async function approvedMirrorRemoval(queryClient: QueryClient, organizationSlug: string, terms: {
  readonly namespace: string;
  readonly volumeMachine: MachineId;
  readonly volume: string;
  readonly mirror: Placed;
}): Promise<string> {
  const fresh = await freshSealing(queryClient, organizationSlug, () => new MirrorRemovalNotApproved(UNREAD));
  if (fresh.sealing.state !== "ready") throw new MirrorRemovalNotApproved(UNREAD);
  const now = Date.now();
  const draft = mirrorStopStep({
    cluster: fresh.sealing.publicKey,
    namespace: terms.namespace,
    volume_machine: terms.volumeMachine,
    volume: terms.volume,
    mirror_machine: Schema.decodeUnknownSync(rustMachineIdSchema)(terms.mirror.machine),
    slot: terms.mirror.slot,
    // SAFETY: an OperationId is any fresh unique token; the Server spends it once.
    operation: crypto.randomUUID().replaceAll("-", "") as OperationId,
    issued_at: now,
    expires_at: now + APPROVAL_WINDOW_MS,
  });
  try {
    const approval: Signed = { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
    return JSON.stringify(approval);
  } catch (error) {
    if (error instanceof PasskeyDeclined) throw new MirrorRemovalNotApproved(error.message);
    if (error instanceof Error && error.name === "NotAllowedError") throw new MirrorRemovalNotApproved("Your passkey didn't answer. Try again.");
    throw new MirrorRemovalNotApproved("Your browser couldn't use a passkey here.");
  }
}
