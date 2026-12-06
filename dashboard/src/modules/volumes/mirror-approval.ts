import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, Placed } from "@ployz/sdk";
import { mirrorStopStep } from "@ployz/sdk/authority";
import { Schema } from "effect";
import { rustMachineIdSchema } from "#/lib/schema";
import { approvalTerms, signStep } from "#/modules/volumes/approval";

export async function approvedMirrorRemoval(queryClient: QueryClient, organizationSlug: string, terms: {
  readonly namespace: string;
  readonly volumeMachine: MachineId;
  readonly volume: string;
  readonly mirror: Placed;
}): Promise<string> {
  return JSON.stringify(await signStep(mirrorStopStep({
    ...await approvalTerms(queryClient, organizationSlug),
    namespace: terms.namespace,
    volume_machine: terms.volumeMachine,
    volume: terms.volume,
    mirror_machine: Schema.decodeUnknownSync(rustMachineIdSchema)(terms.mirror.machine),
    slot: terms.mirror.slot,
  })));
}
