import type { QueryClient } from "@tanstack/react-query";
import type { MachineId, ServiceBirth, StepDigest } from "@ployz/sdk";
import type { SessionOwner, Signer } from "#/modules/passkeys/browser-session";
import { type Approved, approvalTerms, approveStep, asText, timedAt } from "#/modules/volumes/approval";

export async function approvedRetire(queryClient: QueryClient, organizationSlug: string, owner: SessionOwner | null, old: {
  readonly machine: MachineId;
  readonly birth: ServiceBirth;
  readonly number: number;
  readonly branch?: StepDigest;
  readonly never_started?: boolean;
}): Promise<Approved<string>> {
  const { retireStep } = await import("@ployz/sdk/authority");
  const terms = await approvalTerms(queryClient, organizationSlug);
  const step = (signer: Signer, at: number) => retireStep({
    ...timedAt(terms, at), namespace: old.birth.namespace, machine: old.machine, birth: old.birth, number: old.number, branch: old.branch, never_started: old.never_started,
  }, signer);
  return { approval: asText(await approveStep(owner, terms.cluster, step)), expiresAt: terms.expires_at };
}
