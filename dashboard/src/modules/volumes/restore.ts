import type { QueryClient } from "@tanstack/react-query";
import type { ConfigCommand, CopyTerms, EnvironmentRef, MachineId, OperationId, RestoreStaged, Signed, VolumeBirth } from "@ployz/sdk";
import { copyStep } from "@ployz/sdk/authority";
import { mountSetting, volumeNodePath } from "#/modules/config-store/setting-paths";
import { signWithPasskey } from "#/modules/passkeys/passkey-statement";
import { type Approved, approvalTerms, signStep } from "#/modules/volumes/approval";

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

export async function approvedRestore(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms): Promise<Approved<Signed>> {
  const copy = await copyTerms(queryClient, organizationSlug, terms);
  return { approval: await signStep(copyStep(copy)), expiresAt: copy.expires_at };
}

export async function restoreSignedWithProposal(queryClient: QueryClient, organizationSlug: string, terms: RestoreTerms, operation: OperationId): Promise<Signed> {
  const draft = copyStep({ ...await copyTerms(queryClient, organizationSlug, terms), operation });
  return { body: draft.step, signatures: [], proposal: await signWithPasskey(draft.bundle, "workflow") };
}

/** Takes a staged restore back out of the Environment: its new Volume, and the mounts it took from `source`. */
export function undoRestoreCommand(environment: EnvironmentRef, staged: RestoreStaged, source: string): ConfigCommand {
  const mounts = staged.staged.filter((path) => path.endsWith(`.${mountSetting(source)}`));
  return {
    command: "batch",
    environment,
    commands: [volumeNodePath(staged.volume.name), ...mounts].map((path) => ({ command: "discard", environment, path, version: null })),
  };
}
