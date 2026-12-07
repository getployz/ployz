import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, ServiceBirth, StepDigest } from "@ployz/sdk";
import { retireStep } from "@ployz/sdk/authority";
import { approvalTerms, signStep } from "#/modules/volumes/approval";

export async function approvedRetire(queryClient: QueryClient, organizationSlug: string, old: {
  readonly machine: MachineId;
  readonly birth: ServiceBirth;
  readonly number: number;
  readonly branch?: StepDigest;
}): Promise<string> {
  return JSON.stringify(await signStep(retireStep({
    ...await approvalTerms(queryClient, organizationSlug),
    namespace: old.birth.namespace,
    machine: old.machine,
    birth: old.birth,
    number: old.number,
    branch: old.branch,
  })));
}
