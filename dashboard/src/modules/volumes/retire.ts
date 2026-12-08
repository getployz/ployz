import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, ServiceBirth, StepDigest } from "@ployz/sdk";
import { retireStep } from "@ployz/sdk/authority";
import { type Approved, approvalTerms, signStep } from "#/modules/volumes/approval";

export async function approvedRetire(queryClient: QueryClient, organizationSlug: string, old: {
  readonly machine: MachineId;
  readonly birth: ServiceBirth;
  readonly number: number;
  readonly branch?: StepDigest;
  readonly never_started?: boolean;
}): Promise<Approved<string>> {
  const terms = await approvalTerms(queryClient, organizationSlug);
  const step = retireStep({ ...terms, namespace: old.birth.namespace, machine: old.machine, birth: old.birth, number: old.number, branch: old.branch, never_started: old.never_started });
  return { approval: JSON.stringify(await signStep(step)), expiresAt: terms.expires_at };
}
