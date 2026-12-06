import type { QueryClient } from "@tanstack/react-query";
import type { CopyTerms, MachineId, OperationId, Signed, VolumeBirth } from "@ployz/sdk";
import { copyStep } from "@ployz/sdk/authority";
import { signWithPasskey } from "#/modules/passkeys/passkey-statement";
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

async function copyTerms(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms) {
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
  return copy;
}

export async function approvedRestore(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms): Promise<Signed> {
  return signStep(copyStep(await copyTerms(queryClient, organizationSlug, terms)));
}

/** The restore's Copy step under `operation`, a proposal's statement, so the one tap that signs it approves that proposal too. */
export async function proposedRestore(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms, operation: OperationId): Promise<Signed> {
  const draft = copyStep({ ...await copyTerms(queryClient, organizationSlug, terms), operation });
  return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
}
