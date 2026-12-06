import type { QueryClient } from "@tanstack/react-query";
import type { CopyTerms, MachineId, Signed, VolumeBirth } from "@ployz/sdk";
import { copyStep } from "@ployz/sdk/authority";
import { approvalTerms, signStep } from "#/modules/volumes/approval";

export type RestoreTerms = {
  readonly namespace: string;
  readonly machine: MachineId;
  readonly source: string;
  readonly sourceBirth: VolumeBirth | null;
  readonly into: string;
  readonly birth: VolumeBirth;
  readonly point: { readonly guid: string; readonly takenAtSeconds: number };
};

export async function approvedRestore(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms): Promise<Signed> {
  const copy: CopyTerms = {
    ...await approvalTerms(queryClient, organizationSlug),
    namespace: terms.namespace,
    machine: terms.machine,
    source: terms.source,
    point: terms.point.guid,
    taken_at: terms.point.takenAtSeconds * 1000,
    into: terms.into,
    birth: terms.birth,
  };
  if (terms.sourceBirth !== null) copy.source_birth = terms.sourceBirth;
  return signStep(copyStep(copy));
}
