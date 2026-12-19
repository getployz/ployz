import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, Placed } from "@ployz/sdk";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { type Approved, approvalTerms, approveStep, timedAt } from "#/modules/volumes/approval";

export async function approvedMirrorRemoval(queryClient: QueryClient, organizationSlug: string, terms: {
  readonly namespace: string;
  readonly volumeMachine: MachineId;
  readonly volume: string;
  readonly mirror: Placed;
}): Promise<Approved<string>> {
  const { mirrorStopStep } = await import("@ployz/sdk/authority");
  const approval = await approvalTerms(queryClient, organizationSlug);
  const signed = await approveStep((at) => mirrorStopStep({
    ...timedAt(approval, at),
    namespace: terms.namespace,
    volume_machine: terms.volumeMachine,
    volume: terms.volume,
    mirror_machine: Schema.decodeUnknownSync(rustMachineIdSchema)(terms.mirror.machine),
    slot: terms.mirror.slot,
  }));
  return { approval: JSON.stringify(signed), expiresAt: approval.expires_at };
}
